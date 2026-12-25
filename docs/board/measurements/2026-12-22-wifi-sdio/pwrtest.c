// SPDX-License-Identifier: (MIT OR GPL-2.0)
// Measurement instrument: does the enable line, does the supply line take the chip's bus interface
// away? A card that is still selected answers CMD52; one that lost its power does not until it is
// enumerated again. Function 0 only, no value of the card is printed, the host stays bound.
#include <linux/module.h>
#include <linux/io.h>
#include <linux/delay.h>
#include <linux/mmc/card.h>
#include <linux/mmc/host.h>
#include <linux/mmc/sdio_func.h>
#include <linux/mmc/sdio_ids.h>
static void __iomem *g_, *h_;
enum { B2 = 0x8, B3 = 0x100, LEVEL = 0x0, SET = 0x18, CLR = 0x24 };
static int asks(struct sdio_func *f) { int e = 0; sdio_f0_readb(f, 0x00, &e); return e; }
static int probe(struct sdio_func *f, const struct sdio_device_id *id)
{
	static const u32 off[] = { 100, 1000, 5000, 10000, 50000, 200000 }; int i, e, off_e;
	if (strcmp(mmc_hostname(f->card->host), "mmc1")) return -ENODEV;
	sdio_claim_host(f);
	pr_info("pwrtest: caps %08x %08x hc2 %08x supply=%d enable=%d answer=%d\n", readl(h_ + 0x40), readl(h_ + 0x44), readl(h_ + 0x3c),
		!!(readl(g_ + B2) & BIT(3)), !!(readl(g_ + B3) & BIT(20)), asks(f));
	writel(BIT(20), g_ + B3 + CLR); msleep(20); e = asks(f);
	writel(BIT(20), g_ + B3 + SET); msleep(20);
	pr_info("pwrtest: enable low 20 ms: answer while low=%d after=%d\n", e, asks(f));
	for (i = 0; i < ARRAY_SIZE(off); i++) {
		writel(BIT(20), g_ + B3 + CLR); writel(BIT(3), g_ + B2 + CLR);
		usleep_range(off[i], off[i] + 20);
		off_e = readl(g_ + B2) & BIT(3) ? 1 : 0;
		writel(BIT(3), g_ + B2 + SET); msleep(10); writel(BIT(20), g_ + B3 + SET); msleep(20);
		e = asks(f);
		pr_info("pwrtest: supply off %u us (level read %d): answer=%d\n", off[i], off_e, e);
		if (e) break;
	}
	sdio_release_host(f);
	return -ENODEV;
}
static void gone(struct sdio_func *f) { }
static const struct sdio_device_id ids[] = { { SDIO_DEVICE(SDIO_ANY_ID, SDIO_ANY_ID) }, {} };
static struct sdio_driver drv = { .name = "pwrtest", .id_table = ids, .probe = probe, .remove = gone };
static int __init in(void)
{
	g_ = ioremap(0xd4019000, 0x200); h_ = ioremap(0xd4280800, 0x200);
	return g_ && h_ ? sdio_register_driver(&drv) : -ENOMEM;
}
static void __exit out(void) { sdio_unregister_driver(&drv); iounmap(g_); iounmap(h_); }
module_init(in); module_exit(out); MODULE_LICENSE("Dual MIT/GPL");
