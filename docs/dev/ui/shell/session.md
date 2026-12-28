# Session management and the login greeter

**Status:** Implemented (TASK-0065B, 2026-07-02) — greeter → login → session shell,
manifest-driven, with authority-side launch gating. The login asks for the user's
password (RFC-0138 part 2): the vault in keystored proves it, sessiond sees a grant.

## Authority split (ADR-0036 discipline: one authority per service)

| Concern | Authority | Where |
|---|---|---|
| WHO exists, WHICH session is active | `sessiond` | `source/services/sessiond/` (state machine `state.rs`, user registry `users.rs`, the login decision `serve.rs`) |
| Whether a typed password is the user's | the vault (`keystored`) | `PROVE` → a grant; `LOGIN_CHECK` from sessiond (RFC-0138) |
| What the login window LOOKS like | the greeter APP | `userspace/apps/greeter/` (a DSL app; SystemUI only NAMES it via `product.toml`'s `greeter = "…"`) |
| What a user's session means as a SHELL | SystemUI (library) | `resolve_product(product_id)` — the user's `product` string names a product manifest |
| Rendering, hit-testing, input relay | `windowd` | `compositor/runtime/greeter.rs`, `session_client.rs`, `interaction.rs` |
| Pre-session launch enforcement | `abilitymgr` | `design.rs` `SessionGate` + os-lite live gate |

windowd renders and relays only — it never forges session state. sessiond never
knows what "desktop chrome" is — it stores an opaque SystemUI product id.

## Wire protocol (`nexus_wire::sessiond`, magic `S,N`, version 2)

- `OP_GET_STATE (1)` → `[status, state(0=greeter,1=active,2=locked), active_idx, count, entries…]`,
  entry = `[id_len,id, name_len,name, product_len,product]` (UTF-8).
  The DSL surface exposes this as `svc.session.users()` →
  `List<SessionUser{id, label}>` (records, so `login` gets the ID while the UI
  shows the display name) plus `svc.session.active()` → the id at `active_idx`.
  Pre-selection is the AUTHORITY's answer: the DSL cannot index a list, and
  "just take the first one" client-side would be exactly the break this
  document forbids.
- `OP_LOGIN (2)`: `[id_len, id…, grant[16]]` → `[status, product_len, product…]`. The grant
  is what the vault gave the sender for a right password (`PROVE{login}`), all zero for a user
  without one. sessiond never sees a password. Its order (`serve.rs`, host-tested in
  `tests/login.rs`): decode, find the user, refuse unless the state is `Greeter` — before the
  vault is asked, a grant is good for one use — then ONE blocking `LOGIN_CHECK{user, grant,
  prover}` to keystored, where `prover` is the kernel's sender id of the login request, then
  `login()`. Only the vault's `OK` starts a session; an exchange that fails in any way refuses,
  also for a user without a password. keystored never waits on sessiond (its watch is sent
  unanswered), so the two cannot wait on each other. A version-1 frame gets the legacy
  one-byte answer. `auto_login` asks nobody: it is the image's decision.
  The `Locked` state and `OP_LOCK (3)` (reserved, `STATUS_UNSUPPORTED`) pin the lock-screen
  seam: the lock will be `PROVE{login}` and a `LOGIN` accepted in `Locked` for the same user.
- Statuses: OK, MALFORMED, UNSUPPORTED, UNKNOWN_USER, WRONG_STATE, DENIED (the vault does
  not take the grant), UNAVAILABLE (the vault did not answer), DAMAGED (the credential opens
  in no copy). A refusal is one line: `sessiond: login refused (why=proof|vault|damaged|state)`.
- Codecs host-tested with golden frames in `nexus-wire`.

## The password's way (RFC-0138 part 2)

The keys reach the greeter's app-host like any typing. The whole password is in three places:
that app-host process (the store field the secure field binds, and the one `PROVE` frame), the
kernel's copy of the frame, keystored. app-host's part:

- `svc.session.login(user, secret)` = `PROVE{login}` to the vault, then `LOGIN{user, grant}` to
  sessiond; `secret` `""`, or a vault that says the user has no password, = `LOGIN` with the
  zero grant. It is a chain of legs in the table of calls (`svc_calls.rs`, `effect_vault/`):
  the window never waits for the proof, each reply is taken only from the service asked (the
  kernel's sender id), and a chain whose plan was cancelled gets no further leg.
- Frames, the grant and the reply buffers are overwritten when dropped; the runtime overwrites
  the string arguments of every host call after the call, and a store field a `secure` field
  bound is secret for the life of the mount: no undo step, never persisted, its old value
  overwritten on every write ([runtime.md](../../dsl/runtime.md)).
- Lines carry a class and nothing typed: `apphost: dsl svc session.login
  ok|wrong|wait|denied|damaged|unavailable`.

The greeter (`userspace/apps/greeter`) shows what the vault says about the selected user
(`svc.vault.state`, asked at load, on every pick and after every failure): no password — the
arrow alone; a password — the field; a wait — the field disabled and one line with the time
(not counted down; the host raises `VaultEvent::WaitOver` from one deadline); a damaged record
— no field and a line; no answer — "please enter it again", the field stays.

## Manifests

- **Users** (`source/services/sessiond/manifests/users.toml`): one
  `[user.<id>]` section per user (`display_name`, `product`); optional
  `[session] auto_login = "<id>"` runs the SAME `login()` transition without a
  greeter (proof lanes, kiosk deployments). Validation: ≥1 user, unique ids,
  non-empty fields, auto_login must be registered.
- **Greeter appearance** is the greeter app's own (`userspace/apps/greeter`, DSL): the
  windowd-era appearance manifest (`greeter.toml`, "pixel values at the canonical 1280x800
  mode") and its parser were deleted 2026-10-09 (TASK-0251 step 3b, the 1080p size sweep) —
  nothing had read them since the greeter became an app.

## Flow

1. Boot: windowd brings up the desktop base (wallpaper, present) exactly as
   before; after the framebuffer design its session probe asks sessiond
   (250 ms cadence, ~6 s bound).
2. `sessiond: greeter (n=…)` → windowd launches the greeter APP
   (`compositor/runtime/session.rs`, `STATE_GREETER ⇒ launch_app("greeter")`).
   The old windowd-internal renderer — a blurred+dimmed wallpaper with an SDF
   avatar card baked into Plane 1 — has been DELETED, its appearance config
   with it (2026-10-09).
3. While the greeter owns the display, ALL shell affordances are dead
   (host-tested `interaction::resolve_click_session`): no topbar, no corner
   hotspot, no windows. Additionally `abilitymgr` refuses `OP_LAUNCH` with
   `STATUS_DENIED` unless sessiond reports an active session (fail-closed;
   marker `abilitymgr: launch denied (session)`).
4. Submit → `svc.session.login(id, secret)` → the vault's `PROVE`, then `OP_LOGIN` with the
   grant → sessiond's `LOGIN_CHECK` →
   `sessiond: session start (user=… product=…)` → windowd restores the
   pristine base, resolves the product through SystemUI and applies it →
   `windowd: session shell visible (product=…)`.
5. sessiond unreachable (e.g. removed from the image): bounded probe, then
   `windowd: session unavailable (auto shell)` — today's default shell; the
   boot NEVER bricks on the session authority.

## Marker ladder

`sessiond: ready` → `sessiond: greeter (n=…)` (or `… session start (… auto)`) →
`windowd: greeter visible` → `sessiond: session start (user=… product=…)` →
`windowd: session shell visible (product=…)`. Wiring: `init: windowd
route->sessiond ok`, `init: abilitymgr route->sessiond ok`. Degradations:
`windowd: session unavailable (auto shell)`, `windowd: login failed`,
`abilitymgr: launch denied (session)`, `abilitymgr: session gate unreachable (deny)`.

## Proof lanes

The interactive proof injector (`tools/qmp_visible_input_inject.py`) logs in
exactly like a user: its lane scenario's `login` step (ADR-0089,
`proof-manifest/scenarios/*.toml`) reads the greeter's Submit circle from
app-host's handler dump, clicks it closed-loop and waits for `windowd: session
shell visible` before the next step. Lanes that need an unattended shell set `auto_login` in
the users manifest instead. The required marker ladder includes
`sessiond: ready` + `windowd: greeter visible`.

## Follow-ups (deliberately out of scope)

Credential auth behind OP_LOGIN (keystored-backed), lock/unlock UI (`Locked`
reserved), session switching, multi-user avatar grid, per-app session scoping
(TASK-0080D app runtime).

## DSL greeter view (TASK-0080B)

The greeter's VIEW is re-authored in the DSL
(`userspace/apps/greeter/`, host proofs in
`tests/systemui_bootstrap_shell_host/`) — **this contract is unchanged**:
the DSL page renders `svc.session.users` and dispatches
`svc.session.login`; sessiond remains the sole session authority. The OS
swap (DSL greeter replacing the native view) lands with TASK-0080C.
