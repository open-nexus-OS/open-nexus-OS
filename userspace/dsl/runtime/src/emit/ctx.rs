// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! What one emit carries from node to node: the state it reads and what it collects.

use super::slots::SlotFrame;
use super::Dep;
use crate::anim::AnimIntent;
use crate::interact::HandlerEntry;
use crate::reduce::{eval, EvalCtx};
use crate::store::{StoreSlot, Value};
use crate::{DeviceEnv, LocaleSource, RtError};
use alloc::{string::String, vec::Vec};
use nexus_dsl_ir::ui_ir_capnp as ir;
use nexus_theme_tokens::Tokens;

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
    /// The scroll containers emitted — `(node path, nodeId)`, resolved like `handlers`.
    pub scrolls: &'a mut Vec<(Vec<u32>, u64)>,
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
    pub(super) fn eval(&mut self, expr: ir::expr::Reader<'_>) -> Result<Value, RtError> {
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

    pub(super) fn symbol(&self, id: u32) -> &str {
        self.symbols.get(id as usize).map(String::as_str).unwrap_or("")
    }
}
