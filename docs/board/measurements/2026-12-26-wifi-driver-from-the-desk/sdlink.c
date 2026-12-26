// SPDX-License-Identifier: (MIT OR GPL-2.0)
// Measurement instrument: runs the operations of our own SDIO transport (32 bytes each) on function 1
// of the WiFi chip while the stock driver is not loaded, so the desk runs our chip code on the chip.
#include <linux/module.h>
#include <linux/miscdevice.h>
#include <linux/uaccess.h>
#include <linux/vmalloc.h>
#include <linux/slab.h>
#include <linux/delay.h>
#include <linux/ktime.h>
#include <linux/mutex.h>
#include <linux/mmc/sdio_func.h>
#include <linux/mmc/sdio_ids.h>
#include <linux/mmc/host.h>
#include <linux/mmc/card.h>
struct op { u8 kind, func; __le16 flags; __le32 addr, len, a, b, c, tag, zero; } __packed;
struct done { __le32 tag; __le16 status, flags; __le32 value, aux; } __packed;
#define MAXOPS 128
#define ROOM (1u << 20)
static struct sdio_func *fn; static DEFINE_MUTEX(lock);
static u8 *in, *out; static size_t outlen; static u8 *bounce;
static void rest(u32 us) { if (us >= 50) usleep_range(us, us + us / 8 + 1); else if (us) udelay(us); }
static int rd(u32 addr, u32 len, u32 *v)
{
	int e = 0; __le32 w = 0;
	if (len == 1) *v = sdio_readb(fn, addr, &e);
	else if (len == 4) *v = sdio_readl(fn, addr, &e);
	else if (!(e = sdio_memcpy_fromio(fn, bounce, addr, len))) { memcpy(&w, bounce, len); *v = le32_to_cpu(w); }
	return e;
}
static int wr(u32 addr, u32 len, u32 v)
{
	int e = 0; __le32 w = cpu_to_le32(v);
	if (len == 1) { sdio_writeb(fn, v, addr, &e); return e; }
	if (len == 4) { sdio_writel(fn, v, addr, &e); return e; }
	memcpy(bounce, &w, len); return sdio_memcpy_toio(fn, addr, bounce, len);
}
static ssize_t exec(struct file *f, const char __user *u, size_t n, loff_t *o)
{
	u32 count, i, at, dl = 0; struct op *op; struct done *d; int bad = 0; size_t used;
	if (n < 4 || n > ROOM) return -EINVAL;
	if (mutex_lock_interruptible(&lock)) return -EINTR;
	if (!fn) { mutex_unlock(&lock); return -ENODEV; }
	if (copy_from_user(in, u, n)) { mutex_unlock(&lock); return -EFAULT; }
	count = le32_to_cpup((__le32 *)in); at = 4 + count * sizeof(*op);
	if (!count || count > MAXOPS || at > n) { mutex_unlock(&lock); return -EINVAL; }
	op = (struct op *)(in + 4); d = (struct done *)out; used = count * sizeof(*d); memset(out, 0, used);
	sdio_claim_host(fn);
	for (i = 0; i < count; i++) {
		u32 a = le32_to_cpu(op[i].a), b = le32_to_cpu(op[i].b), c = le32_to_cpu(op[i].c);
		u32 addr = le32_to_cpu(op[i].addr), len = le32_to_cpu(op[i].len), v = 0, t; int e = 0, st = 0;
		u16 fl = le16_to_cpu(op[i].flags);
		d[i].tag = op[i].tag;
		if (op[i].kind == 8) dl = len;
		if (bad) { d[i].status = cpu_to_le16(2); if (op[i].kind == 8) at += dl; if (op[i].kind == 7 && used + len <= ROOM) { memset(out + used, 0, len); used += len; } if (le16_to_cpu(op[i].flags) & 1) bad = 0; continue; }
		if (addr > 0x1ffff || ((op[i].kind >= 2 && op[i].kind <= 5) && len != 1 && len != 2 && len != 4)) { st = 6; goto next; }
		switch (op[i].kind) {
		case 1: if (fl & 4) sdio_writeb(fn, a, addr, &e); else v = sdio_readb(fn, addr, &e);
			if (!e && (fl & 8)) v = sdio_readb(fn, addr, &e); break;
		case 2: e = rd(addr, len, &v); break;
		case 3: e = wr(addr, len, a); break;
		case 4: e = rd(addr, len, &v); if (!e) e = wr(addr, len, (v & ~b) | a); break;
		case 5: st = 1;
			for (t = 0; t < (c & 0xffff); t++) { e = rd(addr, len, &v); if (e) break; if ((v & a) == b) { st = 0; break; } rest(c >> 16); }
			break;
		case 6: rest(a); break;
		case 7: if (used + len > ROOM || len > 65536) { st = 6; break; }
			e = fl & 2 ? sdio_readsb(fn, bounce, addr, len) : sdio_memcpy_fromio(fn, bounce, addr, len);
			memcpy(out + used, bounce, len); used += len; break;
		case 8: if (at + len > n || len > 65536) { st = 6; break; }
			memcpy(bounce, in + at, len); at += len;
			e = fl & 2 ? sdio_writesb(fn, addr, bounce, len) : sdio_memcpy_toio(fn, addr, bounce, len); break;
		case 11: v = sdio_f0_readb(fn, 0x05, &e); break; /* the function's interrupt waits */
		default: st = 6;
		}
		if (e) st = e == -EILSEQ ? 3 : 4;
next:		d[i].status = cpu_to_le16(st); d[i].value = cpu_to_le32(v); d[i].aux = cpu_to_le32(e); if (st) bad = 1; if (fl & 1) bad = 0;
	}
	sdio_release_host(fn); outlen = used; mutex_unlock(&lock); return n;
}
static ssize_t back(struct file *f, char __user *u, size_t n, loff_t *o)
{
	ssize_t r; mutex_lock(&lock); r = min(n, outlen); if (copy_to_user(u, out, r)) r = -EFAULT; mutex_unlock(&lock); return r;
}
static const struct file_operations ops = { .owner = THIS_MODULE, .write = exec, .read = back };
static struct miscdevice dev = { .minor = MISC_DYNAMIC_MINOR, .name = "sdlink", .fops = &ops, .mode = 0600 };
static int probe(struct sdio_func *f, const struct sdio_device_id *id)
{
	int e; if (f->num != 1) return -ENODEV;
	sdio_claim_host(f); e = sdio_enable_func(f); if (!e) e = sdio_set_block_size(f, 512);
	if (!e) { f->card->quirks |= MMC_QUIRK_LENIENT_FN0; sdio_f0_writeb(f, 0x03, 0x04, &e); }
	sdio_release_host(f);
	if (e) return e;
	mutex_lock(&lock); fn = f; mutex_unlock(&lock); dev_info(&f->dev, "sdlink: function open\n"); return 0;
}
static void gone(struct sdio_func *f) { mutex_lock(&lock); fn = NULL; mutex_unlock(&lock); sdio_claim_host(f); sdio_disable_func(f); sdio_release_host(f); }
static const struct sdio_device_id ids[] = { { SDIO_DEVICE(0x024c, 0xb852) }, {} };
static struct sdio_driver drv = { .name = "sdlink", .id_table = ids, .probe = probe, .remove = gone };
static int __init start(void)
{
	int e = -ENOMEM; in = vzalloc(ROOM); out = vzalloc(ROOM); bounce = kmalloc(65536, GFP_KERNEL | GFP_DMA);
	if (!in || !out || !bounce) goto free;
	e = sdio_register_driver(&drv); if (e) goto free;
	e = misc_register(&dev); if (!e) return 0;
	sdio_unregister_driver(&drv);
free:	vfree(in); vfree(out); kfree(bounce); return e;
}
static void __exit stop(void) { misc_deregister(&dev); sdio_unregister_driver(&drv); vfree(in); vfree(out); kfree(bounce); }
module_init(start); module_exit(stop); MODULE_LICENSE("Dual MIT/GPL");
