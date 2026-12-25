// SPDX-License-Identifier: (MIT OR GPL-2.0)
// Measurement instrument: the host's registers while the card's signalling changes to 1.8 V.
// From the first CMD5 with an argument to the end of CMD3 a thread reads a fixed list of registers
// and keeps every change with its time. It reads only; the host is active in that window.
#include <linux/module.h>
#include <linux/tracepoint.h>
#include <linux/vmalloc.h>
#include <linux/debugfs.h>
#include <linux/ktime.h>
#include <linux/kthread.h>
#include <linux/io.h>
#include <linux/wait.h>
#include <linux/mmc/host.h>
#include <linux/mmc/core.h>
#define CAP 20000
struct rec { u64 t; u32 kind, at, val, pad; } __packed; /* kind 0 host reg, 1 gpio, 2 pad, 9 command done */
static char *host = "mmc1"; module_param(host, charp, 0400);
static struct rec *log_; static atomic_t used; static u32 loops;
static const u32 regs[] = { 0x24, 0x28, 0x2c, 0x30, 0x34, 0x38, 0x3c, 0x100, 0x104, 0x108, 0x10c, 0x110, 0x114, 0x118, 0x11c, 0x120, 0x160, 0x178 };
static const u32 gpios[] = { 0x8, 0x100 };          /* levels of bank 2 and bank 3 */
static const u32 pads[] = { 0x40, 0x44, 0x48, 0x4c, 0x50, 0x54 };
static void __iomem *h_, *g_, *p_; static struct task_struct *th; static DECLARE_WAIT_QUEUE_HEAD(wq);
static int run_; static struct tracepoint *tp, *ts; static struct dentry *dir; static struct debugfs_blob_wrapper blob;
static void put(u32 kind, u32 at, u32 val)
{
	int i = atomic_inc_return(&used) - 1;
	if (i < CAP) { log_[i].t = ktime_get_ns(); log_[i].kind = kind; log_[i].at = at; log_[i].val = val; }
}
static int loop(void *d)
{
	u32 h[ARRAY_SIZE(regs)], g[ARRAY_SIZE(gpios)], p[ARRAY_SIZE(pads)], v; int i, first; u64 end;
	while (!kthread_should_stop()) {
		wait_event_interruptible(wq, READ_ONCE(run_) || kthread_should_stop());
		first = 1; end = ktime_get_ns() + 100000000ull;
		while (READ_ONCE(run_) && !kthread_should_stop() && ktime_get_ns() < end) {
			for (i = 0; i < ARRAY_SIZE(regs); i++) { v = readl(h_ + regs[i]); if (first || v != h[i]) { h[i] = v; put(0, regs[i], v); } }
			for (i = 0; i < ARRAY_SIZE(gpios); i++) { v = readl(g_ + gpios[i]); if (first || v != g[i]) { g[i] = v; put(1, gpios[i], v); } }
			for (i = 0; i < ARRAY_SIZE(pads); i++) { v = readl(p_ + pads[i]); if (first || v != p[i]) { p[i] = v; put(2, pads[i], v); } }
			first = 0; loops++;
		}
		WRITE_ONCE(run_, 0);
	}
	return 0;
}
static void done(void *d, struct mmc_host *h, struct mmc_request *mrq)
{
	u32 op;
	if (strcmp(mmc_hostname(h), host) || !mrq->cmd) return;
	op = mrq->cmd->opcode;
	if (op == 0 || op == 5 || op == 11 || op == 3 || op == 7) put(9, op, mrq->cmd->error ? (u32)mrq->cmd->error : mrq->cmd->resp[0]);
	if (op == 5 && mrq->cmd->arg) { WRITE_ONCE(run_, 1); wake_up_interruptible(&wq); }
	if (op == 3) WRITE_ONCE(run_, 0);
}
static void begin(void *d, struct mmc_host *h, struct mmc_request *mrq)
{
	if (strcmp(mmc_hostname(h), host) || !mrq->cmd) return;
	if (mrq->cmd->opcode == 11 || mrq->cmd->opcode == 3) put(8, mrq->cmd->opcode, mrq->cmd->arg);
}
static void find(struct tracepoint *t, void *p) { if (!strcmp(t->name, "mmc_request_done")) tp = t; if (!strcmp(t->name, "mmc_request_start")) ts = t; }
static int __init in(void)
{
	int e; log_ = vzalloc(CAP * sizeof(*log_)); if (!log_) return -ENOMEM;
	for_each_kernel_tracepoint(find, NULL);
	h_ = ioremap(0xd4280800, 0x200); g_ = ioremap(0xd4019000, 0x200); p_ = ioremap(0xd401e000, 0x400);
	if (!tp || !ts || !h_ || !g_ || !p_) return -ENOENT;
	th = kthread_create(loop, NULL, "vsrec"); if (IS_ERR(th)) return PTR_ERR(th);
	kthread_bind(th, 6); wake_up_process(th);
	blob.data = log_; blob.size = CAP * sizeof(*log_);
	dir = debugfs_create_dir("vsrec", NULL); debugfs_create_blob("log", 0400, dir, &blob); debugfs_create_u32("loops", 0400, dir, &loops);
	e = tracepoint_probe_register(tp, done, NULL); if (!e) e = tracepoint_probe_register(ts, begin, NULL);
	return e;
}
static void __exit out(void)
{
	tracepoint_probe_unregister(tp, done, NULL); tracepoint_probe_unregister(ts, begin, NULL); tracepoint_synchronize_unregister();
	kthread_stop(th); debugfs_remove(dir); iounmap(h_); iounmap(g_); iounmap(p_); vfree(log_);
}
module_init(in); module_exit(out); MODULE_LICENSE("Dual MIT/GPL");
