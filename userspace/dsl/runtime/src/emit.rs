// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! View emission: IR view tree + committed state → `LayoutNode` scene,
//! recording state→node dependencies with their invalidation class.

mod deps;
mod modifiers;
mod parts;
mod slots;
use modifiers::apply_modifier;
use slots::{emit_slot_items, SlotFrame};

use crate::anim::{AnimIntent, AnimKind};
use crate::interact::{HandlerAction, HandlerEntry};
use crate::reduce::{eval, EvalCtx};
use crate::registry::{self, Mods};
use crate::store::{StoreSlot, Value};
use crate::{DeviceEnv, LocaleSource, RtError};
use alloc::{string::String, vec::Vec};
use nexus_dsl_ir::ui_ir_capnp as ir;
use nexus_layout_types::LayoutNode;
use nexus_theme_tokens::Tokens;

/// What a state change to a depended-on field must invalidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Damage {
    None,
    Paint,
    Layout,
}

/// One recorded dependency: this (store, field) feeds a site of `damage` class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dep {
    pub store: u32,
    pub field: u32,
    pub damage: Damage,
}

/// `'a` = the current emit frame (borrowed state + the slot-frame chain);
/// `'p` = the program message the capnp readers point into. Two lifetimes so
/// a `SlotFrame` can hold readers from the message while borrowing the frame
/// that created it — without depending on capnp reader variance.
pub(crate) struct EmitCtx<'a, 'p> {
    pub stores: &'a [StoreSlot],
    /// The instance the node being emitted belongs to: `ROOT_INSTANCE` outside
    /// a keyed collection, `keyed_item_id(template.nodeId, key)` inside one
    /// (TASK-0077B P1). Keyed stores resolve through it.
    pub instance: u64,
    /// Every instance identity this emit produced. A keyed store drops the
    /// state of instances that are NOT in here, so a removed row cannot leak
    /// its fields for the life of the program.
    pub live_instances: &'a mut Vec<u64>,
    pub locals: &'a mut [Option<Value>],
    pub params: &'a [Value],
    pub device: &'a dyn DeviceEnv,
    pub locale: &'a dyn LocaleSource,
    pub tokens: &'a dyn Tokens,
    pub symbols: &'a [String],
    pub deps: &'a mut Vec<Dep>,
    /// Interactive regions collected during emission (paths in the final tree).
    pub handlers: &'a mut Vec<HandlerEntry>,
    /// Animation intents collected during emission — `(node path, intent)`,
    /// resolved to a pre-order box id after emit (same walk as `handlers`).
    pub anim_intents: &'a mut Vec<(Vec<u32>, AnimIntent)>,
    /// Kinded overlays in emit order (TASK-0074), box ids resolved after emit like `handlers`.
    pub overlays: &'a mut crate::overlay::OverlayStack,
    /// Absolute child-index path of the node currently being emitted.
    pub path: Vec<u32>,
    pub components: capnp::struct_list::Reader<'p, ir::component::Owned>,
    /// The slot bodies THIS component instance received (RFC-0084), or `None`
    /// for a page / a component emitted outside any reference.
    pub slots: Option<&'a SlotFrame<'a, 'p>>,
    /// The node being emitted sits inside an opaque surface (`pane`, `overlay`): its kit widget
    /// and its modifiers resolve `glassCard` through [`registry::PaneTokens`] (RFC-0116).
    pub on_opaque: bool,
}

impl EmitCtx<'_, '_> {
    fn eval(&mut self, expr: ir::expr::Reader<'_>) -> Result<Value, RtError> {
        let mut ctx = EvalCtx {
            stores: self.stores,
            instance: self.instance,
            locals: self.locals,
            params: self.params,
            device: self.device,
            locale: self.locale,
        };
        eval(&mut ctx, expr)
    }

    fn symbol(&self, id: u32) -> &str {
        self.symbols.get(id as usize).map(String::as_str).unwrap_or("")
    }
}

/// Emits one view node into a `LayoutNode`.
pub(crate) fn emit_view<'p>(
    ctx: &mut EmitCtx<'_, 'p>,
    node: ir::view_node::Reader<'p>,
) -> Result<LayoutNode, RtError> {
    use ir::view_node::Which;
    match node.which().map_err(|_| RtError::Malformed)? {
        Which::Widget(widget) => {
            let widget = widget.map_err(|_| RtError::Malformed)?;
            emit_widget(ctx, widget)
        }
        Which::Branch(branch) => {
            let branch = branch.map_err(|_| RtError::Malformed)?;
            // Branch structure depends on its conds: layout class.
            let mut chosen: Option<capnp::struct_list::Reader<'_, ir::view_node::Owned>> = None;
            for arm in branch.get_arms().map_err(|_| RtError::Malformed)?.iter() {
                let cond = arm.get_cond().map_err(|_| RtError::Malformed)?;
                ctx.record_deps(cond, Damage::Layout);
                if chosen.is_none() {
                    if let Value::Bool(true) = ctx.eval(cond)? {
                        chosen = Some(arm.get_body().map_err(|_| RtError::Malformed)?);
                    }
                }
            }
            let body = match chosen {
                Some(body) => body,
                None => branch.get_else_body().map_err(|_| RtError::Malformed)?,
            };
            // A single-node body is TRULY transparent: emit it directly, no
            // wrapper box and no extra path segment. A wrapper here reset the
            // flex context — `.grow()/.height()` on the page column stopped
            // stretching once the platform-override `if` wrapped it (the
            // collapsed-shell bug). Multi-node bodies keep the column wrapper
            // so the branch stays a single node.
            if body.len() == 1 {
                return emit_view(ctx, body.get(0));
            }
            let mut children = Vec::with_capacity(body.len() as usize);
            for (j, child) in body.iter().enumerate() {
                ctx.path.push(j as u32);
                let emitted = emit_view(ctx, child)?;
                ctx.path.pop();
                children.push(emitted);
            }
            Ok(registry::build_widget("Stack", &[], &Mods::default(), ctx.tokens, children))
        }
        Which::ForEach(for_each) => {
            // Standalone collection (no widget parent): a plain column wraps
            // the items so the branch output stays one node. INSIDE a widget
            // the items SPLICE into the parent instead (emit_widget) — a
            // wrapper box there reset the parent's row/wrap flex context.
            let for_each = for_each.map_err(|_| RtError::Malformed)?;
            let mut children = Vec::new();
            emit_for_each_items(ctx, for_each, &[], 0, &mut children)?;
            Ok(registry::build_widget("Stack", &[], &Mods::default(), ctx.tokens, children))
        }
        Which::ComponentRef(component_ref) => {
            let component_ref = component_ref.map_err(|_| RtError::Malformed)?;
            let component = ctx.components.get(component_ref.get_component());
            // Resolve args in the component's prop order.
            let prop_defs = component.get_props().map_err(|_| RtError::Malformed)?;
            let args = component_ref.get_args().map_err(|_| RtError::Malformed)?;
            let mut params = Vec::with_capacity(prop_defs.len() as usize);
            for prop in prop_defs.iter() {
                let mut value = Value::Unit;
                for arg in args.iter() {
                    if arg.get_name() == prop.get_name() {
                        let expr = arg.get_value().map_err(|_| RtError::Malformed)?;
                        ctx.record_deps(expr, Damage::Layout);
                        value = ctx.eval(expr)?;
                        break;
                    }
                }
                params.push(value);
            }
            // The frame the callee's `Slot` placeholders will read. It carries
            // the CALLER's params and a snapshot of the CALLER's locals, so a
            // slot body evaluates in the scope it was WRITTEN in — not the one
            // it is rendered in (RFC-0084 §4). The snapshot is not paranoia:
            // `locals` are shared across this boundary, so a `for` inside the
            // callee can overwrite a caller loop binding before the body runs.
            //
            // Built ONLY when this reference actually binds a slot. The
            // snapshot deep-clones `locals` (Values carry Str/List), and this
            // arm runs for every component reference in every emit — paying
            // that on the app-host's hot emit path,
            // for the overwhelming majority of references that bind nothing,
            // would be a per-frame allocation regression.
            let args = component_ref.get_slots().map_err(|_| RtError::Malformed)?;
            let frame = if args.is_empty() {
                None
            } else {
                // A reference whose bodies only forward slots (`{ Slot body }`) reads no caller
                // local — its placeholders resolve in the caller's own frame, which holds its
                // snapshot — so it copies none (a window kit splits its panes this way).
                let locals =
                    if slots::forwards_only(args) { Vec::new() } else { ctx.locals.to_vec() };
                Some(SlotFrame { args, params: ctx.params, locals, parent: ctx.slots })
            };
            // Emit the component body with its own params (locals shared —
            // slots are per-body and component bodies allocate fresh ones).
            let view = component.get_view().map_err(|_| RtError::Malformed)?;
            let path = ctx.path.clone();
            let mut inner = EmitCtx {
                stores: ctx.stores,
                instance: ctx.instance,
                live_instances: ctx.live_instances,
                locals: ctx.locals,
                params: &params,
                device: ctx.device,
                locale: ctx.locale,
                tokens: ctx.tokens,
                symbols: ctx.symbols,
                deps: ctx.deps,
                handlers: ctx.handlers,
                anim_intents: ctx.anim_intents,
                overlays: ctx.overlays,
                path,
                components: ctx.components,
                slots: frame.as_ref(),
                on_opaque: ctx.on_opaque,
            };
            emit_view(&mut inner, view)
        }
        Which::Slot(slot_ref) => {
            // A placeholder that is NOT a direct widget child (a lone branch-arm
            // body, say). The branch precedent applies: one node returns
            // transparently, zero or many wrap — a wrapper here cannot reset a
            // parent's flex context because there is no widget parent to reset.
            // Authors should prefer the widget-child form, which splices.
            let slot_ref = slot_ref.map_err(|_| RtError::Malformed)?;
            let mut nodes = Vec::new();
            emit_slot_items(ctx, slot_ref.get_slot(), &[], 0, &mut nodes)?;
            if nodes.len() == 1 {
                return Ok(nodes.remove(0));
            }
            Ok(registry::build_widget("Stack", &[], &Mods::default(), ctx.tokens, nodes))
        }
    }
}

/// Emits every item of a `ForEach` (List body) directly into `out`, path-
/// tagged at its REAL tree position (`prefix` + `base + out.len()`), so the
/// items are honest direct children of whatever node receives `out`.
fn emit_for_each_items<'p>(
    ctx: &mut EmitCtx<'_, 'p>,
    for_each: ir::for_each::Reader<'p>,
    prefix: &[u32],
    base: u32,
    out: &mut Vec<LayoutNode>,
) -> Result<(), RtError> {
    let binding = for_each.get_binding().map_err(|_| RtError::Malformed)?;
    ctx.record_deps(binding, Damage::Layout);
    let items = match ctx.eval(binding)? {
        Value::List(items) => items,
        _ => return Err(RtError::TypeMismatch),
    };
    let slot = for_each.get_bind_slot() as usize;
    let template = for_each.get_template().map_err(|_| RtError::Malformed)?;
    let key_expr = for_each.get_key_expr().map_err(|_| RtError::Malformed)?;
    let windowed = for_each.get_windowed();
    let mut seen_keys: Vec<Vec<u8>> = Vec::with_capacity(items.len());
    for item in items {
        *ctx.locals.get_mut(slot).ok_or(RtError::MissingLocal)? = Some(item);
        let outer_instance = ctx.instance;
        if windowed {
            // Keyed identity: evaluate the key and enforce uniqueness
            // (stable ids for the retained tree; duplicate keys would
            // silently corrupt instance state).
            let key = ctx.eval(key_expr)?;
            let mut bytes = Vec::new();
            key.key_bytes(&mut bytes);
            if seen_keys.contains(&bytes) {
                return Err(RtError::DuplicateKey);
            }
            // THE instance identity (TASK-0077B P1). Not a new scheme: this is
            // the runtime half of the one `nexus_dsl_ir::node_id` already
            // documents as an IR contract, and that `docs/dev/dsl/ir.md`
            // already promises — "keyed items keep their local state across
            // reorders". It is derived from the template's PERSISTED nodeId and
            // the item's own key, so it survives a reorder by construction: the
            // identity contains no position.
            ctx.instance = nexus_dsl_ir::node_id::keyed_item_id(template.get_node_id(), &bytes);
            ctx.live_instances.push(ctx.instance);
            seen_keys.push(bytes);
        }
        for &seg in prefix {
            ctx.path.push(seg);
        }
        ctx.path.push(base + out.len() as u32);
        let emitted = emit_view(ctx, template)?;
        ctx.instance = outer_instance;
        ctx.path.pop();
        for _ in prefix {
            ctx.path.pop();
        }
        out.push(emitted);
    }
    Ok(())
}

fn emit_widget<'p>(
    ctx: &mut EmitCtx<'_, 'p>,
    widget: ir::widget::Reader<'p>,
) -> Result<LayoutNode, RtError> {
    let kind = String::from(ctx.symbol(widget.get_kind()));

    // Props (layout class — text/content changes measurement).
    let prop_list = widget.get_props().map_err(|_| RtError::Malformed)?;
    let mut props: Vec<(String, Value)> = Vec::with_capacity(prop_list.len() as usize);
    for prop in prop_list.iter() {
        let expr = prop.get_value().map_err(|_| RtError::Malformed)?;
        ctx.record_deps(expr, Damage::Layout);
        let value = ctx.eval(expr)?;
        props.push((String::from(ctx.symbol(prop.get_name())), value));
    }

    // Modifiers.
    let mut mods = Mods::default();
    for modifier in widget.get_modifiers().map_err(|_| RtError::Malformed)?.iter() {
        apply_modifier(ctx, modifier, &mut mods)?;
    }

    // A kinded overlay joins the scene's overlay stack (TASK-0074).
    crate::overlay::note_kinded(ctx, &mods)?;

    // Handlers: capture at emit time (payloads snapshot the current state /
    // loop bindings — see module docs). Disabled nodes take no input.
    if !mods.disabled {
        for handler in widget.get_handlers().map_err(|_| RtError::Malformed)?.iter() {
            use ir::handler::Which;
            let action = match handler.which() {
                Ok(Which::Dispatch(Ok(dispatch))) => {
                    let payload_list = dispatch.get_payload().map_err(|_| RtError::Malformed)?;
                    let mut payload = Vec::with_capacity(payload_list.len() as usize);
                    for arg in payload_list.iter() {
                        // Payload state reads: Paint-class dep so any change
                        // re-emits and re-captures the payload.
                        ctx.record_deps(arg, Damage::Paint);
                        payload.push(ctx.eval(arg)?);
                    }
                    Some(HandlerAction::Dispatch {
                        event: dispatch.get_event(),
                        case: dispatch.get_case(),
                        payload,
                    })
                }
                Ok(Which::Navigate(Ok(path_expr))) => {
                    ctx.record_deps(path_expr, Damage::Paint);
                    match ctx.eval(path_expr)? {
                        crate::store::Value::Str(path) => Some(HandlerAction::Navigate { path }),
                        _ => return Err(RtError::TypeMismatch),
                    }
                }
                Ok(Which::Bind(Ok(bind))) => {
                    // v1.8: the bind states its own derivation, so no widget
                    // kind is consulted here (see `crate::bind`).
                    let value = bind.get_value().map_err(|_| RtError::Malformed)?;
                    let get = bind.get_target().map_err(|_| RtError::Malformed)?;
                    let path_list = get.get_path().map_err(|_| RtError::Malformed)?;
                    let mut path = Vec::with_capacity(path_list.len() as usize);
                    for i in 0..path_list.len() {
                        path.push(path_list.get(i));
                    }
                    Some(HandlerAction::Bind { store: get.get_store(), path, value })
                }
                // emitProp handlers route through component instances — wired
                // with the instance/params work (see the task ledger).
                _ => None,
            };
            if let Some(action) = action {
                ctx.handlers.push(HandlerEntry {
                    path: ctx.path.clone(),
                    instance: ctx.instance,
                    trigger: handler.get_trigger(),
                    action,
                    press_offset: registry::press_offset(&kind, &props),
                    autofocus: mods.autofocus,
                    press: mods.press,
                });
            }
        }
    }

    // The surface this node sits on (its own context), and the one its children sit on: an opaque
    // material (`pane`, `overlay`) puts them on an opaque surface, a blur material on glass, any
    // other node leaves the surface as it is (a card on a pane is still on the pane). The `Panel`
    // widget is a panel unless its material says otherwise.
    let on_opaque = ctx.on_opaque;
    let surface =
        mods.material.or((kind == "Panel").then_some(nexus_layout_types::Material::Panel));
    if let Some(material) = surface {
        if material.opaque() {
            ctx.on_opaque = true;
        } else if material.blurs() {
            ctx.on_opaque = false;
        }
    }

    // Children. Their final-tree position depends on the kit builder's
    // structure (registry::child_path) — prefix + base keep handler/text
    // paths honest.
    let child_list = widget.get_children().map_err(|_| RtError::Malformed)?;
    let (prefix, base) = registry::child_path(&kind);
    let mut children = Vec::with_capacity(child_list.len() as usize);
    for child in child_list.iter() {
        // A ForEach child SPLICES its items into THIS widget (no wrapper box
        // — a wrapper reset the parent's row/wrap flex context: the grid
        // rendered as a column). Paths are tagged at the real positions.
        if let Ok(ir::view_node::Which::ForEach(Ok(fe))) = child.which() {
            emit_for_each_items(ctx, fe, prefix, base, &mut children)?;
            continue;
        }
        // A Slot child SPLICES the caller's body into THIS widget for the same
        // reason (RFC-0084 §5): a wrapper would reset the flex context, so
        // `Stack { Slot content }.grow(1)` would stop growing the moment the
        // caller passed more than one node. An unbound slot adds nothing.
        if let Ok(ir::view_node::Which::Slot(Ok(slot_ref))) = child.which() {
            emit_slot_items(ctx, slot_ref.get_slot(), prefix, base, &mut children)?;
            continue;
        }
        for &seg in prefix {
            ctx.path.push(seg);
        }
        ctx.path.push(base + children.len() as u32);
        let emitted = emit_view(ctx, child)?;
        ctx.path.pop();
        for _ in prefix {
            ctx.path.pop();
        }
        children.push(emitted);
    }

    // Inherently-animated KIT WIDGET: emit a CONTINUOUS loop intent for this
    // node (paint-time transform loop — a per-frame re-emit allocates every
    // frame, so it is out). The intent VALUE carries the loop sub-kind
    // (`crate::anim::LOOP_*`); the animated part is a stable pre-order child
    // offset of the builder's fixed structure, so the host targets child
    // boxes without any rebuild.
    if let Some(sub) = loop_subkind(&kind, &props) {
        ctx.anim_intents.push((
            ctx.path.clone(),
            AnimIntent::new(AnimKind::Loop, animation::MotionToken::Pulse.id(), sub),
        ));
    }
    parts::stamp_parts(ctx, &kind, &props);
    ctx.on_opaque = on_opaque;
    let pane = registry::PaneTokens(ctx.tokens);
    let tokens: &dyn nexus_theme_tokens::Tokens = if on_opaque { &pane } else { ctx.tokens };
    Ok(registry::build_widget(&kind, &props, &mods, tokens, children))
}

/// Continuous-loop sub-kind for inherently-animated kit widgets (None = the
/// widget does not loop). Mirrors the registry arms: a `ProgressBar` is
/// indeterminate exactly when it has no Int `value` prop.
fn loop_subkind(kind: &str, props: &[(String, Value)]) -> Option<i32> {
    match kind {
        "Skeleton" => Some(crate::anim::LOOP_SHIMMER),
        "Spinner" => Some(crate::anim::LOOP_CAROUSEL),
        "LevelBars" => Some(crate::anim::LOOP_LEVEL),
        "ProgressBar" if !props.iter().any(|(n, v)| n == "value" && matches!(v, Value::Int(_))) => {
            Some(crate::anim::LOOP_SWEEP)
        }
        _ => None,
    }
}

/// Stamps a motion intent (`.animate`/`.transition`/`.effect`) onto the
/// current node's path. Reads the first argument as the curated motion token
/// (resolved to its stable `animation::MotionToken` id) and, for
/// animate/effect, evaluates the second argument as the driving `value:` /
/// `trigger:` expression — recording it as a PAINT dependency and snapshotting
/// the committed value so the host can detect a change on the next emit. An
/// unknown token (the checker rejects it) or a missing value is a no-op.
///
/// `.animate` and `.effect` read DIFFERENT things out of that expression, and
/// conflating them cost a day of debugging:
///
///   * `.animate(token, value:)` is a PRESENT/ABSENT binding — the host seeds
///     the node at `MotionToken::resting(prop, value != 0)`, and for every
///     opacity-primary token that means a zero value rests it INVISIBLE. A
///     value that cannot be folded to a number therefore must NOT become 0:
///     it stamps no intent at all, so the node paints normally. Failing open
///     is not politeness here — the alternative failure is a silently blank
///     surface with a perfectly correct scene behind it.
///   * `.effect(token, trigger:)` only ever asks "did this change since the
///     last emit". It has no present/absent semantics, so any value that can
///     be reduced to a stable token works — including a `Str`, which used to
///     collapse to a constant 0 and made every string-triggered effect in the
///     system dead code.
pub(super) fn stamp_anim(
    ctx: &mut EmitCtx<'_, '_>,
    args: capnp::struct_list::Reader<'_, ir::token_arg::Owned>,
    kind: AnimKind,
) -> Option<AnimIntent> {
    let token_name = match args.get(0).which() {
        Ok(ir::token_arg::Which::Token(sym)) => alloc::string::String::from(ctx.symbol(sym)),
        _ => return None,
    };
    let token = animation::MotionToken::from_name(&token_name).map(|t| t.id())?;
    // Driving value snapshot (animate/effect carry a second expr arg; a
    // transition is a lifecycle event with no expr → "present" = 1).
    let value = match kind {
        // `Loop` is never authored via a modifier (the runtime emits it for a
        // widget); `stamp_anim` only handles the modifier kinds.
        AnimKind::Loop | AnimKind::Bound => return None,
        AnimKind::Transition => crate::anim::transition_identity(&ctx.path),
        AnimKind::Animate | AnimKind::Effect => {
            let second = (args.len() > 1).then(|| args.get(1))?;
            match second.which() {
                Ok(ir::token_arg::Which::Expr(Ok(expr))) => {
                    ctx.record_deps(expr, Damage::Paint);
                    match ctx.eval(expr) {
                        // An `.animate` value that is not a number has no
                        // present/absent reading — stamp NOTHING rather than
                        // guess 0 and hide the node.
                        Ok(v) if kind == AnimKind::Animate => presence_i32(&v)?,
                        Ok(v) => change_token_i32(&v),
                        Err(_) => return None,
                    }
                }
                Ok(ir::token_arg::Which::Boolean(b)) => i32::from(b),
                Ok(ir::token_arg::Which::Int(i)) => {
                    i.clamp(i32::MIN as i64, i32::MAX as i64) as i32
                }
                _ => return None,
            }
        }
    };
    let intent = AnimIntent::new(kind, token, value);
    ctx.anim_intents.push((ctx.path.clone(), intent));
    Some(intent)
}

/// Stamps `.motion(duration, curve)` onto the current node: an [`AnimKind::Bound`] intent whose
/// token packs the pair and whose value is the node's identity (its emitted path), so the host
/// keys its rest record by the node's place, not its number. An unknown name (the checker
/// rejects it) stamps nothing.
pub(super) fn stamp_bound(
    ctx: &mut EmitCtx<'_, '_>,
    args: capnp::struct_list::Reader<'_, ir::token_arg::Owned>,
) {
    let name = |i: u32| match (args.len() > i).then(|| args.get(i)).map(|a| a.which()) {
        Some(Ok(ir::token_arg::Which::Token(sym))) => {
            Some(alloc::string::String::from(ctx.symbol(sym)))
        }
        _ => None,
    };
    let (Some(d), Some(c)) = (name(0), name(1)) else { return };
    let (Some(d), Some(c)) = (crate::anim::duration_named(&d), crate::anim::curve_named(&c)) else {
        return;
    };
    let identity = crate::anim::transition_identity(&ctx.path);
    let intent = AnimIntent::new(AnimKind::Bound, crate::anim::pack_bound(d, c), identity);
    ctx.anim_intents.push((ctx.path.clone(), intent));
}

/// The PRESENCE reading of an `.animate(…, value:)` expression: `Some(n)` when
/// the value has an honest zero/non-zero meaning, `None` when it does not.
///
/// `None` is the whole point. A `Str`, a record or a list says nothing about
/// whether a node is present, and answering 0 on its behalf rests the node at
/// opacity 0 — invisible, permanently, with no diagnostic anywhere.
fn presence_i32(v: &Value) -> Option<i32> {
    match v {
        Value::Bool(b) => Some(i32::from(*b)),
        Value::Int(i) => Some((*i).clamp(i32::MIN as i64, i32::MAX as i64) as i32),
        Value::Fx(raw) => Some((raw >> 32).clamp(i32::MIN as i64, i32::MAX as i64) as i32),
        _ => None,
    }
}

/// The CHANGE token of an `.effect(…, trigger:)` expression — any stable `i32`
/// that differs when the value differs. Effects only diff this against the
/// previous emit, so a hash is exactly the right resolution for a string: a
/// collision costs one missed attention effect and nothing else.
///
/// Note `Fx` keeps its integer-part reading here rather than hashing the raw
/// fixed-point bits: a trigger that fires on every sub-pixel step of an
/// animated number would be an attention effect firing at frame rate.
fn change_token_i32(v: &Value) -> i32 {
    match v {
        Value::Str(s) => fnv1a_i32(s.as_bytes()),
        other => presence_i32(other).unwrap_or(0),
    }
}

/// FNV-1a over the bytes, folded into an `i32`. Allocation-free and stable
/// across emits, which is all a change detector needs.
fn fnv1a_i32(bytes: &[u8]) -> i32 {
    let mut h: u32 = 0x811c_9dc5;
    for &b in bytes {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    // An empty string must not collide with `Int 0`/`Bool false` — those mean
    // "absent" to a `.animate`, and while an effect never reads presence, the
    // two paths share this file and the distinction is cheap to keep.
    h as i32
}
