// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the process gate's model (TASK-0330 P10): the flows that meet at a process without
//! a kernel lock — an exit on its own hart, a foreign kill, a spawn, a wait with its reap, a
//! freeze and its thaw, a gift — over the real `Life` and `Orders`. A move of a flow is one
//! hold (a process lock, two in pid order, a thread lock under it) or one atomic write; the
//! thread lock's content and the harts are the model's own (`Body`). What a flow does in a
//! move is the protocol the kernel's paths follow once the kernel lock is gone; a `Break`
//! leaves one rule of it out. `life_tests.rs` walks every interleaving and judges the worlds.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: `life_tests.rs` (host)

use super::*;
use alloc::vec;

pub(super) type Proc = Life<Vec<u8>, u8>;

/// The tasks of a world, by pid: a parent, its child process's leader, that process's thread,
/// a newborn, and a bystander with the kernel's right to kill (the pressure path).
pub(super) const TASKS: usize = 6;
pub(super) const P: usize = 1;
pub(super) const L: usize = 2;
pub(super) const S: usize = 3;
pub(super) const N: usize = 4;
pub(super) const X: usize = 5;

/// One rule of the protocol, left out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Break {
    #[default]
    None,
    /// A gift's `Live` is read in one hold and the gift made in a later one.
    GiftInTwoHolds,
    /// A thread is listed without reading its leader `Live`.
    JoinUnread,
    /// A zombie is published while its hart is still on its space.
    PublishBeforeLeave,
    /// A freeze order reads the word and then writes it (the 8-bit word's `set_pending`).
    FreezeReadsThenWrites,
    /// A dispatch stages the task without reading its order word.
    DispatchUnread,
    /// A start (a spawn's enqueue, a thaw) does not read the task `Live` under its lock.
    StartUnread,
    /// A freeze's executor parks without reading its process still frozen.
    ParkUnread,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Wait {
    #[default]
    Running,
    Preparing,
    Blocked,
}

/// A task's thread state and where it is: the thread lock's content and the owner word.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Body {
    /// A hart runs it (its owner word names a hart).
    pub on_cpu: bool,
    /// On a run queue: its dispatch is its flow's next move.
    pub queued: bool,
    pub wait: Wait,
    /// A wake only ends its wait: found parked by a kill, or frozen.
    pub frozen: bool,
    /// Not started, or parked by a freeze: a start (its spawn's, a thaw's) queues it, once.
    pub suspended: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Op {
    /// `exit()`, or a kill order's execution: the claim on the task's own hart.
    Exit,
    /// A kill of `target`: by its parent (`as_parent`), or by right (a leader's funnel, the
    /// pressure path).
    Kill {
        target: usize,
        as_parent: bool,
    },
    /// The funnel of a claimed `task`, on its own hart (`own`) or a killer's.
    Funnel {
        task: usize,
        own: bool,
    },
    Freeze(usize),
    Thaw(usize),
    Spawn {
        new: usize,
        thread: bool,
    },
    WaitChild,
    Give(usize),
}

/// A funnel's steps after its claim: the thread state (the thread lock, then the word), a
/// leader's threads (one kill each), the leave (an own exit only: the hart is on the kernel's
/// space, the record is free), the publish, and the parent told (woken if it waits).
#[derive(Clone, Copy)]
enum Stage {
    Thread,
    Members,
    Leave,
    Publish,
    Tell,
}

const OWN: [Stage; 5] = [Stage::Thread, Stage::Members, Stage::Leave, Stage::Publish, Stage::Tell];
const EARLY: [Stage; 5] =
    [Stage::Thread, Stage::Members, Stage::Publish, Stage::Tell, Stage::Leave];
const FOREIGN: [Stage; 4] = [Stage::Thread, Stage::Members, Stage::Publish, Stage::Tell];

/// A syscall in progress: its step, and what it carries from hold to hold.
#[derive(Clone, Debug)]
struct Frame {
    op: Op,
    pc: u8,
    todo: Vec<usize>,
    at: usize,
    yes: bool,
}

fn frame(op: Op) -> Frame {
    Frame { op, pc: 0, todo: Vec::new(), at: 0, yes: false }
}

/// What a task's hart does: its syscalls in order (the last first), then user code.
#[derive(Clone, Debug)]
struct Flow {
    who: usize,
    stack: Vec<Frame>,
    /// Past its funnel's leave: the hart finishes the exit on the kernel's space.
    left: bool,
    /// Took a freeze order: parks at its next move.
    parking: bool,
}

#[derive(Clone, Debug, Default)]
pub(super) struct World {
    brk: Break,
    pub life: Vec<Proc>,
    orders: [u32; TASKS],
    pub body: [Body; TASKS],
    flows: Vec<Flow>,
    funnels: [u8; TASKS],
    /// Claimed by a funnel that is not on its own hart.
    foreign: [bool; TASKS],
    pub given: [u8; TASKS],
    pub collected: [u8; TASKS],
    /// A kill of it was admitted while it lived.
    pub killed: [bool; TASKS],
    pub bad: Option<&'static str>,
}

/// Two lives held in pid order: a hold against it is a bug of the model's protocol.
fn two(life: &mut [Proc], low: usize, high: usize) -> (&mut Proc, &mut Proc) {
    assert!(low < high, "process locks nest in ascending pid: {low} then {high}");
    let (head, tail) = life.split_at_mut(high);
    (&mut head[low], &mut tail[0])
}

impl World {
    /// P runs, L is its child process with the thread S, X is a bystander, N is unborn. Each
    /// `plan` gives a task its syscalls; `parked` tasks start blocked on something that never
    /// comes.
    pub fn new(brk: Break, plan: &[(usize, &[Op])], parked: &[usize]) -> Self {
        let mut life: Vec<Proc> = (0..TASKS).map(|_| Proc::new(Vec::new())).collect();
        life[P].first().unwrap();
        life[X].first().unwrap();
        let (parent, leader) = two(&mut life, P, L);
        Life::birth(parent, P as u32, leader, L as u32, false).unwrap();
        let (leader, thread) = two(&mut life, L, S);
        Life::birth(leader, L as u32, thread, S as u32, true).unwrap();
        Life::join(leader, S as u32).unwrap();
        let mut body = [Body { on_cpu: true, ..Body::default() }; TASKS];
        body[0].on_cpu = false;
        body[N] = Body { suspended: true, ..Body::default() };
        for &task in parked {
            body[task] = Body { wait: Wait::Blocked, ..Body::default() };
        }
        let flows = (1..TASKS)
            .map(|who| {
                let ops = plan.iter().find(|(task, _)| *task == who).map_or(&[][..], |plan| plan.1);
                let stack = ops.iter().rev().cloned().map(frame).collect();
                Flow { who, stack, left: false, parking: false }
            })
            .collect();
        Self { brk, life, body, flows, ..Self::default() }
    }

    pub fn flows(&self) -> usize {
        self.flows.len()
    }

    /// One operation on `task`'s order word (the real `Orders`, the word kept as its bits).
    fn word<T>(&mut self, task: usize, op: impl FnOnce(&Orders) -> T) -> T {
        let orders = Orders(AtomicU32::new(self.orders[task]));
        let out = op(&orders);
        self.orders[task] = orders.0.load(Ordering::SeqCst);
        out
    }

    fn top(&mut self, flow: usize) -> &mut Frame {
        self.flows[flow].stack.last_mut().expect("a flow moves its top frame")
    }

    fn pop(&mut self, flow: usize) {
        self.flows[flow].stack.pop();
    }

    pub fn enabled(&self, flow: usize) -> bool {
        let Flow { who, stack, left, parking } = &self.flows[flow];
        let body = &self.body[*who];
        if *left {
            return !stack.is_empty();
        }
        body.queued || (body.on_cpu && (!stack.is_empty() || *parking || self.orders[*who] != 0))
    }

    /// A wake (the thread lock): a blocked thread is queued unless it is frozen; a preparing
    /// one finds its wait ended at its commit.
    fn wake(&mut self, task: usize) {
        let body = &mut self.body[task];
        if body.wait == Wait::Blocked && !body.frozen {
            body.queued = true;
        }
        body.wait = Wait::Running;
    }

    /// The process `task` belongs to, by its leader.
    pub fn leader_of(&self, task: usize) -> usize {
        self.life[task].leader().map_or(task, |leader| leader as usize)
    }

    pub fn step(&mut self, flow: usize) {
        let who = self.flows[flow].who;
        if !self.flows[flow].left {
            if self.body[who].queued {
                return self.dispatch(flow);
            }
            if self.flows[flow].parking {
                return self.park(flow);
            }
            // A trap entry from user mode: before a syscall, or out of user code — never inside
            // a syscall (a frame under way, a funnel, a kill a syscall makes).
            let stack = &self.flows[flow].stack;
            let fresh = |top: &Frame| top.pc == 0 && !matches!(top.op, Op::Funnel { .. });
            let entry = stack.len() < 2 && stack.last().is_none_or(fresh);
            if entry && self.orders[who] != 0 {
                return self.run_order(flow);
            }
        }
        let Frame { op, pc, at, yes, .. } = self.top(flow).clone();
        match op {
            Op::Exit => match self.life[who].claim_exit() {
                Some(claim) => self.claimed(flow, who, true, claim),
                None => self.bad = Some("an exit on its own hart found its claim taken"),
            },
            Op::Kill { target, as_parent } => {
                self.kill(flow, as_parent.then_some(who as u32), target, pc)
            }
            Op::Funnel { task, own } => self.funnel(flow, task, own, pc, at, yes),
            Op::Freeze(target) => self.freeze(flow, who, target, pc, at, yes),
            Op::Thaw(target) => self.thaw(flow, who, target, pc, at),
            Op::Spawn { new, thread } => self.spawn(flow, who, new, thread, pc, at),
            Op::WaitChild => self.wait_child(flow, who, pc, at),
            Op::Give(target) => self.give(flow, target, pc, yes),
        }
    }

    /// A hart picked the task: it reads the order word before it stages the frame.
    fn dispatch(&mut self, flow: usize) {
        let who = self.flows[flow].who;
        (self.body[who].queued, self.body[who].on_cpu) = (false, true);
        let ordered = self.orders[who] != 0;
        match (self.foreign[who], ordered && self.brk == Break::DispatchUnread) {
            (true, _) => self.bad = Some("a task in another's funnel was started"),
            (_, true) => self.bad = Some("an ordered task reached user mode from a dispatch"),
            _ if ordered => self.run_order(flow),
            _ => {}
        }
    }

    /// The order's executor takes the word: a kill is the funnel, a freeze parks next.
    fn run_order(&mut self, flow: usize) {
        match self.word(self.flows[flow].who, Orders::take) {
            Some(Pending::Kill) => self.flows[flow].stack = vec![frame(Op::Exit)],
            Some(Pending::Freeze) => self.flows[flow].parking = true,
            None => {}
        }
    }

    /// A freeze's execution (the leader's lock, the thread lock under it): the task parks if
    /// its process is still frozen — a thaw between the take and here found nothing to start.
    fn park(&mut self, flow: usize) {
        let who = self.flows[flow].who;
        self.flows[flow].parking = false;
        if self.life[self.leader_of(who)].process_frozen() || self.brk == Break::ParkUnread {
            let body = &mut self.body[who];
            (body.frozen, body.suspended, body.on_cpu) = (true, true, false);
        }
    }

    /// A claim's hold took `task`: what it was given is collected in that hold, and the flow
    /// goes on as the task's funnel.
    fn claimed(&mut self, flow: usize, task: usize, own: bool, claim: Claim) {
        self.funnels[task] += 1;
        if self.funnels[task] > 1 {
            self.bad = Some("two funnels ran for one task");
        }
        self.collected[task] += self.life[task].estate.len() as u8;
        self.life[task].estate.clear();
        let todo = claim.threads.iter().map(|&thread| thread as usize).collect();
        let at = claim.parent.unwrap_or(0) as usize;
        *self.top(flow) = Frame { todo, at, ..frame(Op::Funnel { task, own }) };
    }

    /// A kill of `target` by another task; `me`: the parent whose authority it needs.
    fn kill(&mut self, flow: usize, me: Option<u32>, target: usize, pc: u8) {
        match pc {
            // One hold of the target's lock, its thread lock under it: the authority, the look,
            // and the claim if the look found it parked — from then on a wake only ends its
            // wait, and a start reads it not `Live`.
            0 => {
                let life = &self.life[target];
                let refused = me.is_some_and(|me| life.authority(me).is_err());
                if refused || !life.is_live() {
                    return self.pop(flow);
                }
                self.killed[target] = true;
                if self.body[target].on_cpu {
                    self.top(flow).pc = 1;
                    return;
                }
                (self.body[target].queued, self.body[target].frozen) = (false, true);
                self.foreign[target] = true;
                let claim = self.life[target].claim_exit().expect("read live in this hold");
                self.claimed(flow, target, false, claim);
            }
            // It runs on a hart: the order, then the wake of a sleeper.
            1 => {
                self.word(target, |orders| orders.leave(Pending::Kill));
                self.top(flow).pc = 2;
            }
            _ => {
                if self.body[target].wait != Wait::Running {
                    self.wake(target);
                }
                self.pop(flow);
            }
        }
    }

    fn funnel(&mut self, flow: usize, task: usize, own: bool, pc: u8, parent: usize, zombie: bool) {
        let on_own: &[Stage] = if self.brk == Break::PublishBeforeLeave { &EARLY } else { &OWN };
        let stages = if own { on_own } else { &FOREIGN };
        match stages[pc as usize] {
            // Nothing here keeps a later start away: the start's read of `Live` does.
            Stage::Thread => {
                (self.body[task].frozen, self.body[task].wait) = (false, Wait::Running);
                let _ = self.word(task, Orders::take);
            }
            Stage::Members => {
                if let Some(target) = self.top(flow).todo.pop() {
                    let kill = frame(Op::Kill { target, as_parent: false });
                    return self.flows[flow].stack.push(kill);
                }
            }
            Stage::Leave => (self.body[task].on_cpu, self.flows[flow].left) = (false, true),
            Stage::Publish => self.top(flow).yes = self.publish(task),
            Stage::Tell => {
                if zombie && self.body[parent].wait != Wait::Running {
                    self.wake(parent);
                }
            }
        }
        if pc as usize + 1 < stages.len() {
            self.top(flow).pc += 1;
        } else {
            // The funnel's last step ends it: an own exit's hart returns into its loop.
            self.flows[flow].left |= own;
            self.pop(flow);
        }
    }

    /// The funnel's publish (the leader's lock, then the task's); `true`: a zombie.
    fn publish(&mut self, task: usize) -> bool {
        let published = match self.life[task].leader() {
            Some(leader) => {
                let (leader, me) = two(&mut self.life, leader as usize, task);
                Life::publish(me, task as u32, Some(leader), 0, 9)
            }
            None => Life::publish(&mut self.life[task], task as u32, None, 0, 9),
        };
        // A released task is detached and its space destroyed by its publisher, here.
        if published == Ok(Published::Released) && self.body[task].on_cpu {
            self.bad = Some("a task was released while its hart was on its space");
        }
        if published.is_err() {
            self.bad = Some("a funnel published a task it had not claimed");
        }
        published == Ok(Published::Zombie)
    }

    /// The first hold of a freeze or a thaw (the leader's lock): the authority, the process's
    /// freeze and its members in one hold.
    fn set_frozen(&mut self, flow: usize, who: usize, target: usize, frozen: bool) {
        let life = &mut self.life[target];
        if life.authority(who as u32).and_then(|()| life.set_frozen(frozen)).is_err() {
            return self.pop(flow);
        }
        let mut todo: Vec<usize> = life.threads().iter().map(|&thread| thread as usize).collect();
        todo.push(target);
        let top = self.top(flow);
        (top.todo, top.pc) = (todo, 1);
    }

    fn freeze(&mut self, flow: usize, who: usize, target: usize, pc: u8, member: usize, yes: bool) {
        match pc {
            0 => self.set_frozen(flow, who, target, true),
            // A member's look (its thread lock): parked here, or left to its hart.
            1 => match self.top(flow).todo.pop() {
                None => self.pop(flow),
                Some(member) if self.body[member].on_cpu => {
                    let top = self.top(flow);
                    (top.at, top.pc) = (member, 2);
                }
                Some(member) => {
                    let body = &mut self.body[member];
                    (body.queued, body.frozen, body.suspended) = (false, true, true);
                }
            },
            2 if self.brk == Break::FreezeReadsThenWrites => {
                let read = self.word(member, Orders::peek);
                let top = self.top(flow);
                (top.yes, top.pc) = (read != Some(Pending::Kill), 4);
            }
            2 => {
                self.word(member, |orders| orders.leave(Pending::Freeze));
                self.top(flow).pc = 3;
            }
            4 => {
                if yes {
                    self.orders[member] = FREEZE;
                }
                self.top(flow).pc = 3;
            }
            _ => {
                if self.body[member].wait != Wait::Running {
                    self.wake(member);
                }
                self.top(flow).pc = 1;
            }
        }
    }

    /// A start of `task` (its lock, its thread lock under it): a `Live` task that was not
    /// started is queued, once — by its spawn unless it is frozen, by a thaw (`thaw`) anyway.
    fn start(&mut self, task: usize, thaw: bool) {
        if !self.life[task].is_live() && self.brk != Break::StartUnread {
            return;
        }
        let body = &mut self.body[task];
        if !body.suspended || (body.frozen && !thaw) {
            return;
        }
        (body.suspended, body.frozen) = (false, false);
        body.queued = body.wait != Wait::Blocked;
    }

    fn thaw(&mut self, flow: usize, who: usize, target: usize, pc: u8, member: usize) {
        match pc {
            0 => self.set_frozen(flow, who, target, false),
            // A freeze still on its way is withdrawn: the member never parks.
            1 => match self.top(flow).todo.pop() {
                None => self.pop(flow),
                Some(member) => {
                    if !self.word(member, Orders::withdraw_freeze) {
                        let top = self.top(flow);
                        (top.at, top.pc) = (member, 2);
                    }
                }
            },
            _ => {
                self.start(member, true);
                self.top(flow).pc = 1;
            }
        }
    }

    fn spawn(&mut self, flow: usize, who: usize, new: usize, thread: bool, pc: u8, leader: usize) {
        match pc {
            // The commit: the parent's lock, then the child's.
            0 => {
                let (parent, child) = two(&mut self.life, who, new);
                match Life::birth(parent, who as u32, child, new as u32, thread) {
                    Ok(Some(leader)) => {
                        let top = self.top(flow);
                        (top.at, top.pc) = (leader as usize, 1);
                    }
                    Ok(None) => self.top(flow).pc = 2,
                    Err(_) => self.pop(flow),
                }
            }
            // The join (the leader's lock, the newborn's thread lock under it): listed, and
            // frozen as the process is. Refused: the newborn goes through the funnel.
            1 if self.brk == Break::JoinUnread => {
                self.life[leader].threads.push(new as u32);
                self.top(flow).pc = 2;
            }
            1 => match Life::join(&mut self.life[leader], new as u32) {
                Ok(frozen) => {
                    self.body[new].frozen = frozen;
                    self.top(flow).pc = 2;
                }
                Err(_) => {
                    self.top(flow).pc = 2;
                    self.flows[flow].stack.push(frame(Op::Kill { target: new, as_parent: false }));
                }
            },
            _ => {
                self.start(new, false);
                self.pop(flow);
            }
        }
    }

    fn wait_child(&mut self, flow: usize, who: usize, pc: u8, child: usize) {
        match pc {
            0 => {
                self.body[who].wait = Wait::Preparing;
                self.top(flow).pc = 1;
            }
            // The scan: its own lock, then each child's; a zombie is reaped in that hold.
            1 => {
                let children: Vec<usize> =
                    self.life[who].children().iter().map(|&child| child as usize).collect();
                let zombie = children.iter().find(|&&child| self.life[child].exit().is_some());
                if let Some(&child) = zombie {
                    let (parent, zombie) = two(&mut self.life, who, child);
                    Life::reap(parent, who as u32, zombie, child as u32).unwrap();
                    // It found its answer: the wait is abandoned.
                    self.body[who].wait = Wait::Running;
                    let top = self.top(flow);
                    (top.at, top.pc) = (child, 5);
                } else if children.is_empty() {
                    self.body[who].wait = Wait::Running;
                    self.pop(flow);
                } else {
                    self.top(flow).pc = 3;
                }
            }
            // The sleep's read of the order word, after the prepare.
            3 => {
                let ordered = self.orders[who] != 0;
                if ordered {
                    self.body[who].wait = Wait::Running;
                }
                self.top(flow).pc = if ordered { 0 } else { 4 };
            }
            // The commit: asleep unless a wake came since the prepare; then it looks again.
            4 => {
                if self.body[who].wait == Wait::Preparing {
                    (self.body[who].wait, self.body[who].on_cpu) = (Wait::Blocked, false);
                }
                self.top(flow).pc = 0;
            }
            // Outside the locks: the reaped child's space is destroyed.
            _ => {
                if self.body[child].on_cpu {
                    self.bad = Some("a reaped task's hart was still on its space");
                }
                self.pop(flow);
            }
        }
    }

    fn give(&mut self, flow: usize, target: usize, pc: u8, read_live: bool) {
        if self.brk == Break::GiftInTwoHolds && pc == 0 {
            let live = self.life[target].gift().is_ok();
            let top = self.top(flow);
            (top.yes, top.pc) = (live, 1);
            return;
        }
        let given = if pc == 0 {
            self.life[target].give(|estate| estate.push(1)).is_ok()
        } else {
            if read_live {
                self.life[target].estate.push(1);
            }
            read_live
        };
        self.given[target] += given as u8;
        self.pop(flow);
    }
}
