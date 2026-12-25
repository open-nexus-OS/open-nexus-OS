// SPDX-License-Identifier: (MIT OR GPL-2.0)
// Measurement instrument: records every request of one MMC host with its payload at completion.
// Observes only (a tracepoint probe); writes nothing to the host or the card.
#include <linux/module.h>
#include <linux/tracepoint.h>
#include <linux/vmalloc.h>
#include <linux/debugfs.h>
#include <linux/ktime.h>
#include <linux/scatterlist.h>
#include <linux/dma-mapping.h>
#include <linux/mmc/host.h>
#include <linux/mmc/core.h>
#define CAP (48u << 20)
struct rec { u64 t; u32 op, arg, resp; s32 err; u32 len; u32 kind; } __packed; /* kind: 0 none 1 read 2 write */
static char *host = "mmc1"; module_param(host, charp, 0400);
static u8 *buf; static size_t used; static u32 lost; static DEFINE_SPINLOCK(lock);
static struct tracepoint *tp; static struct dentry *dir; static struct debugfs_blob_wrapper blob;
static void done(void *d, struct mmc_host *h, struct mmc_request *mrq)
{
	struct rec r = { .t = ktime_get_ns() }; unsigned long f; struct mmc_data *da = mrq->data; size_t n;
	if (strcmp(mmc_hostname(h), host) || !mrq->cmd) return;
	r.op = mrq->cmd->opcode; r.arg = mrq->cmd->arg; r.resp = mrq->cmd->resp[0]; r.err = mrq->cmd->error;
	if (da) { r.len = da->blksz * da->blocks; r.kind = (da->flags & MMC_DATA_WRITE) ? 2 : 1; if (!r.err) r.err = da->error; }
	spin_lock_irqsave(&lock, f);
	if (used + sizeof(r) + r.len > CAP) { lost++; goto out; }
	/* A host that maps ahead unmaps after this point: without the sync a read shows its buffer from before. */
	if (da && r.kind == 1 && da->sg_count > 0) dma_sync_sg_for_cpu(mmc_dev(h), da->sg, da->sg_len, DMA_FROM_DEVICE);
	n = da ? sg_copy_to_buffer(da->sg, da->sg_len, buf + used + sizeof(r), r.len) : 0;
	r.len = n; memcpy(buf + used, &r, sizeof(r)); used += sizeof(r) + n; blob.size = used;
out:	spin_unlock_irqrestore(&lock, f);
}
static void find(struct tracepoint *t, void *p) { if (!strcmp(t->name, "mmc_request_done")) tp = t; }
static int __init in(void)
{
	int e; buf = vzalloc(CAP); if (!buf) return -ENOMEM;
	for_each_kernel_tracepoint(find, NULL);
	if (!tp) { vfree(buf); return -ENOENT; }
	blob.data = buf; dir = debugfs_create_dir("sdrec", NULL); debugfs_create_blob("log", 0400, dir, &blob); debugfs_create_u32("lost", 0400, dir, &lost);
	e = tracepoint_probe_register(tp, done, NULL); if (e) { debugfs_remove(dir); vfree(buf); } return e;
}
static void __exit out(void) { tracepoint_probe_unregister(tp, done, NULL); tracepoint_synchronize_unregister(); debugfs_remove(dir); vfree(buf); }
module_init(in); module_exit(out); MODULE_LICENSE("Dual MIT/GPL");
