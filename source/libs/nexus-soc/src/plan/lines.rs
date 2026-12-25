// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The lines a consumer node binds, as output and settle steps of its plan: a hub's and a VBUS
//! switch's lines (`hub-gpios`, `vbus-gpios`), a device's reset pulse (`reset-gpios`), and what
//! stands in an SD host's slot (`vmmc-supply`, `mmc-pwrseq`): the switched supply of a chip that is
//! soldered to the bus, and the enable line that resets it. The slot's nodes are reached through
//! the host's own node, so whoever may bring the host up drives them and nobody else.

use nexus_fdt::{Node, Specifier};

use super::{push_pads, Plan, PlanError, Step, SETTLE_MAX_MS};
use crate::provider::{ProviderKind, Providers};
use crate::table;

/// The longest hold of one edge, in microseconds (the settle bound).
const HOLD_MAX_US: u32 = SETTLE_MAX_MS * 1000;

/// One line of a GPIO block: the bank's register base and the line's bit.
#[derive(Clone, Copy)]
struct Line {
    bank: usize,
    bit: u32,
    /// The binding's flag bit 0: asserted = low.
    active_low: bool,
}

impl Line {
    fn of(spec: Specifier<'_>, providers: &Providers) -> Result<Line, PlanError> {
        let kind = ProviderKind::of(spec.provider).ok_or(PlanError::ProviderKindUnknown)?;
        let base = providers.get(kind).ok_or(PlanError::ProviderUnknown(kind))?.base;
        let bank = spec.arg(0).unwrap_or(u32::MAX);
        let line = spec.arg(1).unwrap_or(u32::MAX);
        let offset = table::gpio_bank(kind, bank).ok_or(PlanError::GpioUnknown(bank))?;
        if line >= 32 {
            return Err(PlanError::GpioUnknown(line));
        }
        let active_low = spec.arg(2).unwrap_or(0) & 1 != 0;
        Ok(Line { bank: base + offset as usize, bit: 1 << line, active_low })
    }

    fn drive(self, high: bool) -> Step {
        Step::GpioOut { bank: self.bank, bit: self.bit, high }
    }

    fn assert(self, asserted: bool) -> Step {
        self.drive(asserted != self.active_low)
    }
}

/// Every line of `prop` driven asserted.
pub(super) fn push_lines(
    node: Node<'_>,
    prop: &str,
    providers: &Providers,
    p: &mut Plan,
) -> Result<(), PlanError> {
    for spec in node.specifiers(prop, "#gpio-cells") {
        p.push(Line::of(spec, providers)?.assert(true))?;
    }
    Ok(())
}

/// A device's reset pulse (the mainline PHY binding): its one `reset-gpios` line asserted,
/// `reset-assert-us`, released, `reset-deassert-us`.
pub(super) fn push_reset_pulse(
    node: Node<'_>,
    providers: &Providers,
    p: &mut Plan,
) -> Result<(), PlanError> {
    let mut lines = node.specifiers("reset-gpios", "#gpio-cells");
    let Some(spec) = lines.next() else { return Ok(()) };
    if lines.next().is_some() {
        return Err(PlanError::GpioUnknown(u32::MAX));
    }
    let held = hold(node.prop_u32("reset-assert-us"))?;
    let after = hold(node.prop_u32("reset-deassert-us"))?;
    let line = Line::of(spec, providers)?;
    p.push(line.assert(true))?;
    p.push(settle(held))?;
    p.push(line.assert(false))?;
    p.push(settle(after))
}

/// What stands in the slot of an SD host, powered and out of a reset this plan caused: the enable
/// lines of `mmc-pwrseq` asserted, the supply of `vmmc-supply` off for its `off-on-delay-us`, on,
/// both held, the lines released, the chip's start-up time. Bringing the host up again is
/// therefore the chip's reset. Only the supply resets its bus interface, an enable line does not
/// (measured); a supply that names no off time is switched on and never off. A host without either
/// property (a card slot, an eMMC on a rail that is always on) adds nothing.
pub(super) fn push_slot(
    node: Node<'_>,
    providers: &Providers,
    p: &mut Plan,
) -> Result<(), PlanError> {
    let supply = named(node, "vmmc-supply", "regulator-fixed")?;
    let sequence = named(node, "mmc-pwrseq", "mmc-pwrseq-simple")?;
    for of in [supply, sequence].into_iter().flatten() {
        push_pads(of, providers, p)?;
    }
    let (held, after) = match sequence {
        Some(sequence) => {
            push_lines(sequence, "reset-gpios", providers, p)?;
            let after = sequence.prop_u32("post-power-on-delay-ms").unwrap_or(0);
            if after > SETTLE_MAX_MS {
                return Err(PlanError::SettleTooLong(after));
            }
            (hold(sequence.prop_u32("power-off-delay-us"))?, after)
        }
        None => (0, 0),
    };
    let mut started = 0;
    if let Some(supply) = supply {
        // The binding's rule: the property says the level that switches it on, not the flag.
        let high = supply.prop("enable-active-high").is_some();
        let off = hold(supply.prop_u32("off-on-delay-us"))?;
        if off > 0 {
            for spec in supply.specifiers("gpio", "#gpio-cells") {
                p.push(Line::of(spec, providers)?.drive(!high))?;
            }
            p.push(settle(off))?;
        }
        for spec in supply.specifiers("gpio", "#gpio-cells") {
            p.push(Line::of(spec, providers)?.drive(high))?;
        }
        started = hold(supply.prop_u32("startup-delay-us"))?;
    }
    if held.max(started) > 0 {
        p.push(settle(held.max(started)))?;
    }
    if let Some(sequence) = sequence {
        for spec in sequence.specifiers("reset-gpios", "#gpio-cells") {
            p.push(Line::of(spec, providers)?.assert(false))?;
        }
        if after > 0 {
            p.push(Step::Settle { ms: after })?;
        }
    }
    Ok(())
}

/// The node `prop` names, which must be a `compatible`: one this plan cannot drive (a rail of the
/// power chip) or a phandle that names nothing is refused, not taken for powered.
fn named<'a>(node: Node<'a>, prop: &str, compatible: &str) -> Result<Option<Node<'a>>, PlanError> {
    if node.prop(prop).is_none() {
        return Ok(None);
    }
    match node.specifiers(prop, "#none").next() {
        Some(spec) if spec.provider.is_compatible(compatible) => Ok(Some(spec.provider)),
        _ => Err(PlanError::ProviderKindUnknown),
    }
}

/// A binding's hold in microseconds, absent = none, within the bound.
fn hold(us: Option<u32>) -> Result<u32, PlanError> {
    match us.unwrap_or(0) {
        us if us > HOLD_MAX_US => Err(PlanError::SettleTooLong(us / 1000)),
        us => Ok(us),
    }
}

/// A hold as the executor's pause: whole milliseconds as `Settle`, the rest as `SettleUs`.
fn settle(us: u32) -> Step {
    if us >= 1000 && us % 1000 == 0 {
        Step::Settle { ms: us / 1000 }
    } else {
        Step::SettleUs { us }
    }
}
