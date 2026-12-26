/* SPDX-License-Identifier: BSD-3-Clause */
/* Copyright 2026 Open Nexus OS Contributors */
/* The reference driver on a register file: what it writes, in order. No kernel, no chip. */
#include <linux/firmware.h>

#include "chan.h"
#include "coex.h"
#include "core.h"
#include "debug.h"
#include "efuse.h"
#include "fw.h"
#include "mac.h"
#include "phy.h"
#include "ps.h"
#include "reg.h"
#include "rtw8852b.h"
#include "rtw8852b_common.h"
#include "rtw8852b_rfk.h"
#include "sar.h"
#include "txrx.h"

void oracle_put(const char *text);
int oracle_format(char *out, unsigned long len, const char *format, ...);
long oracle_arg(int i, long otherwise);
u32 oracle_unknown(u64 address);
void oracle_fill_store(int front_end);
void oracle_wrote(u32 reg, u32 value);
int oracle_answers(u32 reg, u32 stored, int written, u32 *out);
/* The reference keeps this one to its file; oracle.sh opens it. */
int rtw89_fw_h2c_scan_list_offload_ax(struct rtw89_dev *dev, int count, struct list_head *stops);

static char line[70000];
#define SAY(...) \
	do { \
		oracle_format(line, sizeof(line), __VA_ARGS__); \
		oracle_put(line); \
	} while (0)

/* The register file, in words. */
#define WORDS 0x20000
static u32 value_of[WORDS];
static u8 written[WORDS];

static u32 stored(u32 at)
{
	return written[at / 4] ? value_of[at / 4] : oracle_unknown(at & ~3u);
}

static u32 word(u32 at)
{
	u32 out;

	if (at / 4 >= WORDS) {
		SAY("BAD read %x\n", at);
		return 0;
	}
	if (oracle_answers(at & ~3u, stored(at), written[at / 4], &out))
		return out;
	return stored(at);
}

static void put(u32 at, u32 value, u32 mask)
{
	if (at / 4 >= WORDS) {
		SAY("BAD write %x\n", at);
		return;
	}
	value_of[at / 4] = (stored(at) & ~mask) | (value & mask);
	written[at / 4] = 1;
	SAY("W %05x %08x\n", at & ~3u, value_of[at / 4]);
	oracle_wrote(at & ~3u, value_of[at / 4]);
}

static u32 read32(struct rtw89_dev *dev, u32 at)
{
	return word(at);
}

static u16 read16(struct rtw89_dev *dev, u32 at)
{
	return word(at) >> 8 * (at & 2);
}

static u8 read8(struct rtw89_dev *dev, u32 at)
{
	return word(at) >> 8 * (at & 3);
}

static void write32(struct rtw89_dev *dev, u32 at, u32 value)
{
	put(at, value, ~0u);
}

static void write16(struct rtw89_dev *dev, u32 at, u16 value)
{
	put(at, (u32)value << 8 * (at & 2), 0xffffu << 8 * (at & 2));
}

static void write8(struct rtw89_dev *dev, u32 at, u8 value)
{
	put(at, (u32)value << 8 * (at & 3), 0xffu << 8 * (at & 3));
}

/* A command to the firmware, whole. */
static int command(struct rtw89_dev *dev, struct rtw89_core_tx_request *request)
{
	struct sk_buff *packet = request->skb;
	u32 i, n = oracle_format(line, sizeof(line), "H ");

	for (i = 0; i < packet->len; i++)
		n += oracle_format(line + n, sizeof(line) - n, "%02x", packet->data[i]);
	oracle_format(line + n, sizeof(line) - n, "\n");
	oracle_put(line);
	return 0;
}

static void nothing(struct rtw89_dev *dev)
{
}

static void nothing_u8(struct rtw89_dev *dev, u8 x)
{
}

static void nothing_bool(struct rtw89_dev *dev, bool x)
{
}

static void nothing_flush(struct rtw89_dev *dev, u32 queues, bool drop)
{
}

static int fine(struct rtw89_dev *dev)
{
	return 0;
}

static u32 plenty(struct rtw89_dev *dev, u8 channel)
{
	return 100;
}

static const struct rtw89_hci_ops bus = {
	.tx_write = command,
	.tx_kick_off = nothing_u8,
	.flush_queues = nothing_flush,
	.reset = nothing,
	.start = fine,
	.stop = nothing,
	.pause = nothing_bool,
	.switch_mode = nothing_bool,
	.recalc_int_mit = nothing,
	.read8 = read8,
	.read16 = read16,
	.read32 = read32,
	.write8 = write8,
	.write16 = write16,
	.write32 = write32,
	.mac_pre_init = fine,
	.mac_post_init = fine,
	.deinit = fine,
	.check_and_reclaim_tx_resource = plenty,
};

/* Time passes only here. */
static u64 now_ns;
unsigned long volatile jiffies;

static void pause_us(unsigned long us)
{
	now_ns += us * 1000ull;
	SAY("D %lu\n", us);
}

void __const_udelay(unsigned long x)
{
	pause_us((x * 1000 / 4295 + 500) / 1000);
}

void __udelay(unsigned long us)
{
	pause_us(us);
}

void usleep_range_state(unsigned long least, unsigned long most, unsigned int state)
{
	pause_us(least);
}

void msleep(unsigned int ms)
{
	pause_us(ms * 1000ul);
}

ktime_t ktime_get(void)
{
	return now_ns += 1000;
}

/* A packet's buffer. */
struct sk_buff *__netdev_alloc_skb(struct net_device *dev, unsigned int len, gfp_t flags)
{
	enum { BEFORE = 256, BEHIND = 512 };
	struct sk_buff *packet = oracle_zalloc(sizeof(*packet));

	packet->head = oracle_zalloc(BEFORE + len + BEHIND);
	packet->data = packet->head + BEFORE;
	skb_reset_tail_pointer(packet);
	packet->end = BEFORE + len + BEHIND;
	return packet;
}

void *skb_put(struct sk_buff *packet, unsigned int len)
{
	void *at = skb_tail_pointer(packet);

	packet->tail += len;
	packet->len += len;
	return at;
}

void *skb_push(struct sk_buff *packet, unsigned int len)
{
	packet->data -= len;
	packet->len += len;
	return packet->data;
}

void skb_trim(struct sk_buff *packet, unsigned int len)
{
	packet->len = len;
	skb_set_tail_pointer(packet, len);
}

void rtw89_debug(struct rtw89_dev *dev, enum rtw89_debug_mask mask, const char *format, ...)
{
}

/* The device as its probe leaves it, with the firmware our image is. */
static struct rtw89_dev *device(void)
{
	static struct rtw89_chip_info chip;
	struct rtw89_dev *dev = oracle_zalloc(sizeof(*dev));
	struct ieee80211_hw *hw = oracle_zalloc(sizeof(*hw));

	hw->wiphy = oracle_zalloc(sizeof(*hw->wiphy));
	hw->priv = dev;
	dev->hw = hw;
	dev->dev = oracle_zalloc(sizeof(*dev->dev));
	/* No store in the crystal's die. */
	memcpy(&chip, &rtw8852b_chip_info, sizeof(chip));
	*(u32 *)&chip.dav_phy_efuse_size = 0;
	*(u32 *)&chip.dav_log_efuse_size = 0;
	dev->chip = &chip;
	dev->hci.ops = &bus;
	dev->hci.type = RTW89_HCI_TYPE_SDIO;
	dev->hal.cv = CHIP_CBV;
	dev->hal.support_cckpd = true;
	set_bit(RTW89_FLAG_POWERON, dev->flags);
	set_bit(RTW89_FLAG_FW_RDY, dev->flags);
	dev->fw.normal.minor_ver = 29;
	dev->fw.normal.sub_ver = 29;
	dev->fw.normal.sub_idex = 19;
	set_bit(RTW89_FW_FEATURE_SCAN_OFFLOAD, dev->fw.feature_map);
	dev->io = rtw89_fw_cmd_ofld_alloc_and_get_io_ops(dev);
	rtw89_core_init(dev);
	return dev;
}

/* What the factory wrote; the parser for this bus asks the kernel, the other one the chip. */
static void factory(struct rtw89_dev *dev, int front_end)
{
	oracle_fill_store(front_end);
	dev->hci.type = RTW89_HCI_TYPE_USB;
	dev->chip->mac_def->parse_efuse_map(dev);
	dev->chip->mac_def->parse_phycap_map(dev);
	dev->hci.type = RTW89_HCI_TYPE_SDIO;
}

/* The antenna is WiFi's: what the part that shares it does for "WiFi only". */
static void alone(struct rtw89_dev *dev)
{
	struct rtw89_mac_ax_coex_gnt grant = {};
	struct rtw89_mac_ax_plt told = {
		.band = 0,
		.tx = RTW89_MAC_AX_PLT_GNT_WL,
		.rx = RTW89_MAC_AX_PLT_GNT_WL,
	};
	int i;

	for (i = 0; i < 2; i++) {
		grant.band[i].gnt_bt_sw_en = 1;
		grant.band[i].gnt_wl_sw_en = 1;
		grant.band[i].gnt_wl = 1;
	}
	rtw89_mac_cfg_gnt(dev, &grant);
	rtw89_mac_cfg_ctrl_path(dev, true);
	rtw89_mac_cfg_plt(dev, &told);
}

/* A station without a network, with a made-up address. */
static struct rtw89_vif_link *station(void)
{
	struct ieee80211_vif *vif = oracle_zalloc(sizeof(*vif) + sizeof(struct rtw89_vif) + 4096);
	struct rtw89_vif *ours = (void *)vif->drv_priv;
	struct rtw89_vif_link *link = oracle_zalloc(sizeof(*link));
	int i;

	vif->type = NL80211_IFTYPE_STATION;
	vif->link_conf[0] = &vif->bss_conf;
	vif->bss_conf.vif = vif;
	vif->bss_conf.beacon_int = 100;
	vif->bss_conf.dtim_period = 1;
	ours->links[0] = link;
	link->rtwvif = ours;
	link->wifi_role = RTW89_WIFI_ROLE_STATION;
	link->self_role = RTW89_SELF_ROLE_CLIENT;
	link->net_type = RTW89_NET_TYPE_NO_LINK;
	for (i = 0; i < 6; i++)
		link->mac_addr[i] = 2 + 16 * i;
	INIT_LIST_HEAD(&link->general_pkt_list);
	return link;
}

/* A channel, and the calibration on it. */
static void tune(struct rtw89_dev *dev, struct rtw89_vif_link *link, const long to[3])
{
	const struct rtw89_chip_ops *ops = dev->chip->ops;
	struct rtw89_channel_help_params help = {};
	struct rtw89_chan channel;
	bool five = to[0] > 14, was = dev->hal.entity_active[0], other;

	rtw89_chan_create(&channel, to[0], to[1], five, to[2]);
	other = rtw89_assign_entity_chan(dev, 0, &channel);
	set_bit(0, dev->hal.entity_map);
	ops->set_channel_help(dev, true, &help, &channel, 0, 0);
	ops->set_channel(dev, &channel, 0, 0);
	SAY("# channel\n");
	ops->set_txpwr(dev, &channel, 0);
	SAY("# power\n");
	ops->set_channel_help(dev, false, &help, &channel, 0, 0);
	if (!was || other)
		ops->rfk_band_changed(dev, 0, &channel);
	ops->ctrl_btg_bt_rx(dev, !five && dev->efuse.rfe_type % 2, 0);
	dev->hal.entity_active[0] = true;
	SAY("# tuned\n");
	ops->rfk_channel(dev, link);
	SAY("# calibrated\n");
}

/* Three stops that only listen, as our scan has them. */
static void scan(struct rtw89_dev *dev, struct rtw89_vif_link *link)
{
	static const u8 where[3] = { 1, 36, 149 }, stay[3] = { 120, 110, 255 };
	struct rtw89_mac_chinfo_ax stops[3] = {};
	struct rtw89_scan_option option = { .enable = true };
	LIST_HEAD(list);
	int i;

	for (i = 0; i < 3; i++) {
		stops[i].period = stay[i];
		stops[i].dwell_time = RTW89_DWELL_TIME;
		stops[i].central_ch = where[i];
		stops[i].pri_ch = where[i];
		stops[i].ch_band = where[i] > 14;
		stops[i].notify_action = BIT(RTW89_SCAN_ENTER_CH_NOTIFY);
		stops[i].pause_data = true;
		stops[i].probe_id = RTW89_SCANOFLD_PKT_NONE;
		stops[i].dfs_ch = true;
		list_add_tail(&stops[i].list, &list);
	}
	rtw89_fw_h2c_scan_list_offload_ax(dev, 3, &list);
	rtw89_fw_h2c_scan_offload_ax(dev, &option, link, false);
	SAY("# scan\n");
}

/* The parts of the reference's start that our code has, in its order. */
void oracle_run(void)
{
	static struct rtw89_regd country = { "00", { 0, 0, 0 } };
	struct rtw89_dev *dev = device();
	struct rtw89_vif_link *link;
	long to[2][3];
	int i;

	for (i = 0; i < 6; i++)
		to[i / 3][i % 3] = oracle_arg(2 + i, 0);
	for (i = 0; i < 3; i++)
		country.txpwr_regd[i] = oracle_arg(1, 0);
	dev->regulatory.regd = &country;
	factory(dev, oracle_arg(0, 1));
	dev->rfe_parms = dev->chip->dflt_parms;
	rtw89_load_txpwr_table(dev, dev->rfe_parms->byr_tbl);
	SAY("# factory\n");
	rtw89_chip_reset_bb_rf(dev);
	rtw89_phy_init_bb_reg(dev);
	SAY("# baseband\n");
	rtw89_phy_init_rf_reg(dev, false);
	SAY("# radio\n");
	dev->chip->ops->btc_set_rfe(dev);
	dev->chip->ops->btc_init_cfg(dev);
	alone(dev);
	SAY("# antenna\n");
	rtw89_phy_dm_init(dev);
	rtw89_mac_set_edcca_mode_bands(dev, true);
	rtw89_mac_cfg_ppdu_status_bands(dev, true);
	rtw89_mac_cfg_phy_rpt_bands(dev, true);
	rtw89_mac_update_rts_threshold(dev);
	rtw89_fw_h2c_init_ba_cam(dev);
	SAY("# start\n");
	link = station();
	rtw89_mac_vif_init(dev, link);
	SAY("# station\n");
	tune(dev, link, to[0]);
	tune(dev, link, to[1]);
	scan(dev, link);
}
