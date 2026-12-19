<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# Animation

Animation should be:

- deterministic for goldens (where asserted),
- bounded in work per frame,
- accessible (reduced motion settings where applicable).

See also:

- `docs/dev/ui/foundations/quality/performance-philosophy.md` for the default frame-budget/degrade stance,
- `docs/dev/ui/foundations/quality/testing.md` for how animation scenes should be exercised.

## Implementation status (TASK-0062 / TASK-0075)

The motion surface below is **implemented** for in-surface DSL nodes: `.animate`,
`.transition`, and `.effect` (`userspace/dsl/core/src/registry.rs`, modifier ids
43/44/45) parse, validate their token against the curated set
(`check/names.rs::check_motion_token`), lower generically, and are now **bound at
runtime** end-to-end. This is **Tier 2** of the animation architecture (ADR-0031,
RFC-0059).

**Tier 1 is implemented too** (Track C): the window transform — windowd animates a
retained window's translate / opacity / uniform scale purely on the GPU (no re-render, no
re-upload). Every window slice carries a `Layer::layer_id` (slot+1); every present carries
every slot's transform (`Command::LayerTransform`, the identity for a free slot) and the frame
planner applies it to the slices of that id. **The encode is always the untransformed base**
(no bake — a baked opacity multiplied with the transform froze windows invisible at 0×x).
**The present is the only frame** (TASK-0338, cycle 53): a tick, a drag step and a scroll step
owe a frame — the next present carries the latest state, names no damage
(`TileRect::NONE`) and the planner redraws only what moved, inside windowd's budget of two
presents in flight, clocked by the display's blank. (The fire-and-forget override ops gpud drew
as frames of its own overflowed the display ring and were retired.)
windowd's own `AnimationDriver` drives the WINDOW TRANSITIONS on it
(`runtime/transitions.rs`): open = fade+scale-in from 92%; close = fade-out then
the deferred close; minimize = fly to the window's EXACT future dock cell
(`dock::dock_slot_rect`, center-to-center — gpud scale is center-anchored) then
the deferred minimize; restore = the reverse fly-in FROM the clicked dock cell
(WM state change runs UP FRONT, springs settle at identity — no deferred
action); fullscreen enter/leave = the geometry flips instantly and the
transform seeds the OLD frame's apparent rect, springing to identity while the
async band re-create swaps in sharp content (the live-resize clamping covers
the gap). Markers: `windowd: transition open/close/minimize/restore/fullscreen`; the
frames they owe are counted on windowd's loop line (`frames(… moved= …)`).

The compositor also owns the **wait cursor** (loading ring): 8 procedurally
rastered ring frames ride the cursor shape cache (slots 5..12 of 16, uploaded
once at arm + retried from the wait tick), and `cursor_wait_tick` cycles them
with the 2-byte `OP_SELECT_CURSOR_SHAPE` on a ~90 ms grid while a launch is
pending — begun by windowd's own `launch_app` (greeter/shell) or the
`CONTROL_LAUNCH_PENDING` surface-control hint an app-host sends on
`svc.ability.launch`, ended by the fresh window's `SURFACE_CREATE` (desktop or
app), with a 4 s failsafe so a crashing launch never wedges the pointer.
Markers: `windowd: cursor ring on/off`.

Pipeline (one engine, host owns the clock, the DSL stays pure —
`docs/dev/dsl/principles.md` §4):

1. **Stamp (DSL, pure).** Emit records a value-typed `AnimIntent{kind, token,
   value}` per animated node and marks the driving `value:`/`trigger:` expression
   a **Paint** dependency (`userspace/dsl/runtime/src/{anim,emit,view}.rs`;
   `View::animations()`). No clock, no physics in the DSL.
2. **Drive (app-host, Tier 2).** The app-host owns an
   `animation::AnimationDriver` (the OS-wide physics SSOT) and diffs the intents
   across re-emits: a changed value (re)starts the token's keyframe/spring;
   mounted resting states are seeded (`source/services/app-host/src/probe/anim.rs`,
   `anim_sync`). It is ticked on the compositor **Choreographer frame pulse**
   (`OP_SURFACE_FRAME`) — the exact cadence scroll momentum rides — so the app is
   out of the per-frame loop and the pulse re-arms only while motion is live.
   On the idle→active edge the driver's clock is re-seeded
   (`AnimationDriver::reset_clock`) so the first tick measures one frame, not the
   whole idle gap — otherwise the keyframe jumps straight to its end (an instant
   pop). Same tick-clock seed the scroll momentum does.
3. **Paint (scene-raster).** Each tick's `SceneUpdate`s fold into a per-node
   `NodeAnim` (opacity/translate/scale) the CPU painter applies
   (`userspace/ui/scene_raster/src/anim.rs`, `paint_row_picked_animated`).

Token → physics mapping (SSOT `userspace/ui/animation/src/motion.rs` +
`userspace/ui/theme-tokens/src/lib.rs`):

| Token | Category | Primary prop (absent) | Secondary (absent) | Duration | Curve |
|---|---|---|---|---|---|
| `snappy` | value | opacity | — | Swift (160ms) | spring-soft `(0.34, 1.2, 0.5, 1)` |
| `smooth` | value | opacity | — | Base (400ms) | smooth `(0.4, 0, 0.2, 1)` |
| `emphasized` | value | opacity | — | Slow (500ms) | spring `(0.34, 1.4, 0.5, 1)` |
| `fade` | transition | opacity | — | Quick (280ms) | smooth |
| `slideUp` | transition | translateY +16 | scale 0.97 (+opacity) | Quick (280ms) | enter `(0.16, 1, 0.3, 1)` |
| `fadeScale` | transition | translateY +10 | scale 0.94 (+opacity) | Slow (500ms) | spring |
| `wiggle` | effect | translateX | the design's shake: −1 +3 −6 +6 −6 +6 −6 +3 −1 px | Slow (500ms) | each step on `cubic-bezier(.36, .07, .19, .97)` (`animation::shake_px`) |
| `pulse` | effect | scale | — | Quick (280ms) | linear (osc.) |
| `slideDown` | transition | translateY −10 | scale 0.96 (+opacity) | Quick (280ms) | enter |
| `pushInline` | transition | translateX −16 | scale 0.96 (+opacity) | Slow (500ms) | spring |
| `menuIn` | transition | opacity | scale 0.92, from the anchor's corner | Quick (280ms) | spring |
| `slideInline` | transition | translateX +14 | — (+opacity) | Quick (280ms) | glide |

The values are the design artifacts' (the SSOT, TASK-0353): the panels' and the
launcher's entrance (`slideUp`/`slideDown`, from 0.97/0.96), the dialogs'
overlay entrance (`fadeScale`: rising 10px from 0.94 on the spring, the scrim
fading in quicker), the system toast's entrance from the leading edge
(`pushInline`), a menu's entrance out of the corner it hangs on (`menuIn`), a page pushed in
from the trailing side inside a surface (`slideInline`: the Control Center's connection list,
the artifact's 0.24 s on the theme's `quick` step). Every driver evaluates the token's curve EXACTLY
(`Easing::Curve`, a `cubic-bezier` solver in `animation::keyframe`) — the app's
keyframe track and the compositor's motion layers (TASK-0354 P3) answer one time
with one value, a spring's overshoot included. A motion layer scales about its
own centre (`Command::LayerTransform` carries a 1/10000 scale and an origin,
RFC-0101 §8).

`menuIn` grows from a corner instead (`MotionOrigin::Anchor`, TASK-0354 P11): on each axis the
edge of the subtree's body (what it paints, without its shadows' reach) that is nearer the edge
of the node carrying the `.transition`; an axis the body is centred on keeps the centre. No
origin crosses the wire: scaling by `s` about a point `o` is scaling by `s` about the centre `c`
and moving by `(1 − s)(o − c)`, and windowd evaluates a layer's offset and its scale on one
curve — app-host adds that offset to the enter's start (`motion_math::anchor_shift`), and the
corner rests within a pixel of its place through the whole motion.
A window's frosted base carries a motion layer whose boxes compose apart
(`motion_math::composes_apart`; a layer is painted on a clear ground): boxes that lie over what is
under them, and a blur root such as the window kit's popover (`.material(overlay)`), whose glass
region the layer claims — windowd blurs what lies below it in the window, under the moving layer
(TASK-0354 P7). A faded opaque pane does not (it resets its rectangle and declares no region).
Such an enter app-host paints itself (also: a full store) and scales about the same corner — `motion_math::anchor_point` is the anchor of the node's transform
and of its damage (`probe/motion_layers.rs::enter_anchor`), so a menu looks the same on both
paths. The damage of an enter the app paints is what moves and paints
(`motion_math::moved_extent`: the popover and its shadow, not the window-wide layer that holds
it), and the log names why the compositor did not take it: `apphost: motion in app (token=
why=)`.

`slideUp` and `slideDown` differ in the side they travel FROM: absent, `slideUp`
sits 16px BELOW its resting place, `slideDown` 10px ABOVE it. Anchor decides — a
sheet rises from the bottom edge, a top-bar drop-down falls out of the bar (the
Control Center rises, as the design artifacts draw it).

A nonzero `value:` is "present/in place", zero is "absent/offset" — the
value-tracking contract (a `Bool` is the canonical driver). Effects fire a bounded
oscillation that returns to identity on every `trigger:` change.

**Reduced motion** is honored for free: a reduced-motion theme resolves
`motion_ms` to 0 and the keyframe track jumps straight to the final frame
(`KeyframeTrack::new` clamps to 1ns) — no per-token special-casing.

**Live demo:** `userspace/apps/counter/ui/pages/CounterPage.nx` authors
`.effect(wiggle, trigger: $state.value)` on the value text (wiggles on every ±)
and `.animate(fadeScale, value: $state.value)` on an activity bar (fades+scales in
while the count is non-zero). Host proof: `apps_compile.rs::counter_emits_animation_intents`.

**Current scope limits** (documented, not silent): TEXT nodes fade + horizontally
translate (`wiggle`); vertical translate and scale apply to **filled** nodes (the
fill path). Whole-node scale/exit transitions and window-level transforms are
Track C (Tier 1). Concurrent animations are capped at `MAX_NODE_ANIMS` /
`MAX_ACTIVE_ANIMATIONS` (6).

### Interaction motion (design feel)

Pointer interactions follow the design artifacts' interaction rules (RFC-0116).
**Hover never changes a control** — no scale, no repaint: it shows the control's
HOVER LAYER, and a press its PRESS LAYER, by opacity alone. Each layer is a WASH
the compositor draws (RFC-0109, materials rule 3): a patch of the store in the
theme's colour (`fillHover` / `fillActive`; over a tint fill — accent, danger,
label… — the on-fill pair, white 14 % / black 12 %) spread over the control the
hover anchors (`app-host/src/hover_wash.rs` picks the child that really draws
the control, so a pill's wash follows the pill's radius, not its square
wrapper's), moved with its scroll layer. The app fades the opacity on the frame
pulse — hover over `swift` (160 ms), press over `instant` (100 ms), the `smooth`
curve — and states it per frame as motion, never a raster
(`app-host/src/interaction_layer.rs`).

A **press is held**: windowd's TAP is the press, its RELEASE the release (or the
pointer leaving the control). While it is down the control dips on the SAME
driver + per-node transform the declared motion uses, by its category
(`app-host/src/press_kind.rs`, from the shape the v3 rules give a role): an
action control (capsule or circle) to 0.95 — `instant` ease-out down, `quick`
spring-soft back; a ghost circle of a window's chrome to 0.88 on the same
curves; an app icon's TILE (the image that is the control; the label stays) to
0.92 on the icon spring both ways, with no layer unless a rounded button holds
it; a row, a tile, a field keep their size and show the press layer only.

Kinds that animate a PART instead of the whole control carry
a structural `press_offset` on their handler (`registry::press_offset`, like
`child_path`) and take no layer: the **toggle** stretches its THUMB along the
travel axis by `round(w · 0.3)`, anchored to the end it stands at
(`NodeAnim.scale_y_pct` — a non-uniform-scale superset where `None` mirrors the
uniform scale byte-identically, radius follows the SMALLER axis so the knob
stays a capsule), slides it in from the old end after the flip — `quick`,
spring-soft — and lets the stretch go with the release.

### State motion: the scene is the rest (TASK-0354 P10)

App-side state motion has ONE model: the scene always holds the rest — where a node belongs
now, laid out and painted as it is — and a motion is a transient deviation from it that decays
to identity and is dropped. A motion skipped at a bound is a jump to the right picture, never a
wrong one. Three declared forms land in one host table (`app-host/src/probe/anim*`):

- **presence — `.animate(token, value:)`**: the runtime writes the absent state into the scene
  (the node's own opacity 0; a kit part the same in its builder). The host plays only the
  change: absent → present is the token's enter from `MotionToken::resting(prop, false)`;
  present → absent is the exit, painted over a base of full opacity (`NodeAnim::base_opacity`)
  and reset to identity when its fade ends. Nothing is held at rest.
- **geometry — `.motion(duration, curve)`**: per declared node a rest record (place, size,
  rotation, opacity) keyed by the node's identity — its emitted path, so the two branches of an
  `if` at one place are one node. A re-layout that changes the rest starts the deviation that
  makes the node look like it still sits where it was (FLIP, `app-host/src/bound_math.rs`):
  translate from the centre delta, scale per axis, rotation, opacity over a base when it travels
  down; a retarget starts from where the node is seen. First sight records; nothing starts
  inside the control the pointer holds; above 128 tracked nodes a node jumps.
- **kit parts**: `registry::motion_parts` in the DSL runtime names a kit widget's moving parts
  by child path (the toggle's on layer and thumb, the checkbox's on layer and mark, the select's
  chevron, the slider's and progress bar's fill) and stamps on each exactly what `.animate` or
  `.motion` would; the widget crates stay free of the animation crate.

`.rotate(deg)` is a rest rotation in the scene (the painter turns a glyph's own shape, ink cut
to the box); `.press(kind)` declares the press dip by role (`press_kind::plan`). The tokens
`pop` (a part that pops in from 60 % on the icon spring) and `swapInline` (content swapped in
place enters 28 px from the side it travels from) are two the design added; `dropIn` (from 10 px
above, glide) and `riseIn` (from 14 px below and 0.985, spring) are the lock screen's clock and
login entrances, both in the `slow` step; `slideInline` (from 14 px on the trailing side, glide,
`quick`) is the side entrance — the opposite side of the toast's `pushInline`, and without its
growth. The artifact's blur on those entrances and its 0.12 s
login delay are not drawn: a compositor transition moves, scales and fades a layer, nothing
more.

### Widget animation (kit widgets)

Inherently-animated **kit widgets** (`userspace/ui/widgets/*`) — the `Skeleton`
loading placeholder, `Spinner`, indeterminate `ProgressBar` — build one *resting*
frame for a `phase`; their motion is the animation system's job, not a re-render.

The binding runs the resting frame through the **same paint-time transform loop**
as the modifiers, NOT a per-frame re-emit. This is a hard constraint: the app-host
heap is a **non-freeing bump allocator**, so re-emitting the whole view every frame
(to advance a widget's internal `phase`) would leak the old scene each frame and
OOM. Instead the runtime stamps a continuous `AnimKind::Loop` intent on the widget
node whose **value carries the loop sub-kind** (`loop_subkind`, `emit.rs`;
`LOOP_*` consts in `nexus-dsl-runtime::anim`), and the app-host drives the
widget's fixed builder structure at paint time
(`AnimState::{sync_loops,tick_loops}`):

- **`LOOP_SWEEP`** (the indeterminate `ProgressBar` pip, 40 % of the track) and
  **`LOOP_SHIMMER`** (the `Skeleton`'s band): the sole child (`root+1`) rides a TranslateX
  **sawtooth** whose place is a function of the clock (`app-host/src/loop_math.rs`) — the pip
  crosses its track in 1.1 s on the smooth curve, the band its block in 1.4 s ease-in-out (the
  design artifacts' timings). It crosses FROM OUTSIDE the track (wholly before its leading
  edge at the start, wholly past its trailing edge at the end — `Sweep::from_outside`), cut by
  the track's rounded clip (`NodeAnim::clip`, the capsule fill's own coverage at its ends); a
  track inside a scroll layer keeps the inside travel. A reduced-motion theme parks the part
  outside (hidden). No spring, no keyframe track, nothing allocated; every loop of a kind is in
  phase and one time gives one pixel on every run.
- **`LOOP_LEVEL`** — `LevelBars`: the four bars (`root+1..=root+4`) each scale from their
  bottom between 40 % and 100 %, 0.7 s each way on ease-in-out, bar `i` 80 ms behind bar `i−1`
  (`loop_math::level_scale_pct`); a reduced-motion theme rests them at full height.
- **`LOOP_CAROUSEL`** — `Spinner`: the 12 spoke children (`root+1..=root+12`)
  get a stepped per-spoke opacity fade (leading spoke opaque, tail fading)
  advanced on a ~80 ms time grid — a rotation with **no springs and no
  rebuild**. The DSL registry builds the spinner `.flat()` (all spokes opaque)
  so the paint-time wash is the only fade — a wash over the baked resting fade
  would double-fade the tail.
- **`LOOP_BREATHE`** — the generic whole-node opacity pulse (spring re-fires
  toward the opposite endpoint on each convergence) stays available for
  future resting-frame widgets.

All five are allocation-free per tick, damage only the widget's rows, keep the
frame pulse armed while the widget is on screen (compositor visibility gating
parks hidden windows), and stop the instant the node leaves the tree. The
widgets' `.phase()` builders remain the deterministic CPU resting-frame API
used by goldens.

**Live demo (boot-proven):** the counter page runs `Skeleton` (shimmer sweep),
`ProgressBar` (indeterminate pip) and `Spinner` (spoke carousel) concurrently;
double-snapshot diffs show band/pip travel + spoke rotation on device.

## Default posture

The default animation model should follow the **idea** of SwiftUI more than CSS:

- animation is usually attached to a **state/value change**,
- transitions are a separate category from ordinary value animation,
- attention effects are explicit rather than hidden in global styles,
- and motion stays token-driven, bounded, and backend-neutral.

We want the **semantics** of SwiftUI with a **shorter authoring syntax** than SwiftUI's default API surface.

## Motion categories

Use three categories:

1. **Value/state animation**
   - a property change is animated because a state value changed
   - examples: opacity, scale, position offset, sheet progress, token-driven color/elevation changes
2. **Transition**
   - insert/remove/open/close/navigation visibility changes
   - examples: fade in, slide up, fade+scale on mount/unmount
3. **Attention effect**
   - explicit user-noticeable motion such as wiggle, shake, pulse
   - should normally be trigger-based rather than permanent

Do not collapse all three into one generic “animation” bucket. They have different intent, testing posture, and degrade
rules.

## Recommended DSL posture

Prefer concise modifier syntax with semantic tokens:

```nx
Button { label: "Continue" }
  .animate(snappy, value: $state.enabled)
  .transition(fadeScale)
  .effect(wiggle, trigger: $state.nudgeTick)
```

Canonical form may still lower to a `modifier { ... }` block, but chaining is the ergonomic surface.

Recommended meaning:

- `.animate(token, value: expr)`
  - animate state/value-driven property changes
- `.transition(token)`
  - define how a node enters/leaves or opens/closes
- `.effect(token, trigger: expr)`
  - run an explicit bounded effect when the trigger changes

This gives us:

- SwiftUI-like state-driven semantics,
- shorter authoring than verbose animation builders,
- and a deterministic separation between ordinary UI motion and attention effects.

## Why not CSS-style `@keyframes` first

Do not make the default model look like free-form CSS animation:

- global `@keyframes` naming and ad-hoc `--animate-*` variables are too web-specific,
- free-form keyframes make backend-neutral behavior harder,
- and “infinite utility animation everywhere” conflicts with our idle-cost and reduced-motion posture.

Illustrative anti-default:

```css
--animate-wiggle: wiggle 1s ease-in-out infinite;
@keyframes wiggle { ... }
```

That style may inspire ergonomics, but it should not be the core contract for this DSL.

## Boundedness and determinism rules

Animation rules must stay compatible with the retained layout/runtime contract:

- prefer animating **paint-only** and **place-only** properties,
- animate measure-affecting properties only with explicit justification,
- use deterministic clocks/timelines in tests,
- coalesce same-frame changes,
- and degrade explicitly when over budget.

Default property posture:

- good default: opacity, transform-like offset/scale, token-driven elevation/emphasis, sheet/sticky progress
- acceptable with care: reserved-size expand/collapse where invalidation stays local
- avoid as a default: free-running layout thrash, text reflow animation, anything that forces repeated full-tree measure

## Reduced motion

Reduced motion is part of the design contract, not an afterthought.

Recommended fallback order:

- replace effect motion with a smaller fade/emphasis change,
- reduce repeat counts and distances,
- shorten or remove non-essential transition motion,
- preserve layout/interaction semantics even when motion is reduced.

For example, `wiggle` under reduced motion should normally degrade to a bounded emphasis/fade pulse rather than keep
rotating forever.

## Attention effects

Effects like `wiggle`, `shake`, `pulse`, or `bounce` should be:

- explicit,
- bounded,
- and usually trigger-based.

Recommended posture:

- prefer `.effect(wiggle, trigger: expr)` over a permanent `.wiggle`,
- stop after a bounded repeat count unless the effect is a documented exception,
- suspend or avoid work when offscreen/inactive where possible,
- and never let “attention” effects dominate idle cost.

## Keyframes posture

Keyframes may exist later, but as a **typed, bounded motion spec**, not as a CSS sublanguage.

Illustrative later direction:

```nx
motion Wiggle {
  duration: 600ms
  repeat: 2
  keyframes {
    0%   { rotate(-3deg) }
    50%  { rotate(3deg) }
    100% { rotate(-3deg) }
  }
}
```

Then:

```nx
Button { label: "Continue" }
  .effect(Wiggle, trigger: $state.nudgeTick)
```

This keeps motion specs typed, namespaced, and compatible with reduced-motion and backend-neutral lowering.

## Testing posture

Animation tests should prefer:

- deterministic fixture state,
- sampled/frozen frames at named times,
- stable reduced-motion behavior,
- and explicit acceptance of which scenes assert goldens vs only behavior.

Typical proof shapes:

- “given state change X, property Y reaches expected sampled values”
- “transition token Z yields deterministic enter/exit frames”
- “effect trigger changes once -> effect runs once with bounded repeats”

## Recommended v1 scope

For v1, keep the motion surface intentionally small:

- `animate(token, value: expr)`
- `transition(token)`
- `effect(token, trigger: expr)`

with a curated token set such as:

- `snappy`
- `smooth`
- `emphasized`
- `fade`
- `slideUp`
- `fadeScale`
- `wiggle`
- `pulse`
- `slideDown`
- `pushInline`
- `menuIn`
- `slideInline`

Anything beyond that should justify itself as a concrete product need rather than arriving as an abstract animation
system.
