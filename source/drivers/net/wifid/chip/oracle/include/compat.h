/* SPDX-License-Identifier: BSD-3-Clause */
/* Copyright 2026 Open Nexus OS Contributors */
/* Names newer than the headers of the kernel on the desk. What uses them is not part of a trace. */
#pragma once

#define ieee80211_radiotap_vht __rt_vht
struct __rt_vht {
	unsigned short known;
	unsigned char flags, bandwidth, mcs_nss[4], coding, group_id;
	unsigned short partial_aid;
};

#include <linux/kernel.h>
#include <linux/leds.h>
#include <net/mac80211.h>

#define eht_mcs he_mcs
#define eht_ltf he_ltf
#define eht_gi he_gi
#define IEEE80211_EML_CAP_EML_PADDING_DELAY_256US 4
#define RX_FLAG_RADIOTAP_VHT 0
#define cfg80211_6ghz_power_type(...) 0
#define for_each_station(sta, hw) for ((sta) = NULL; (sta);)

void *oracle_zalloc(unsigned long n);
#define ORACLE_NEW(x, n) ((__typeof__(x) *)oracle_zalloc(sizeof(x) * (n)))
#define devm_kzalloc_objs(dev, x, n) ORACLE_NEW(x, n)
#define devm_kzalloc_obj(dev, x) ORACLE_NEW(x, 1)
#define devm_kzalloc_flex(dev, x, m, n) \
	((__typeof__(x) *)oracle_zalloc(sizeof(x) + sizeof((x).m[0]) * (n)))
#define kzalloc_obj(x, ...) ORACLE_NEW(x, 1)
#define kzalloc_objs(x, n, ...) ORACLE_NEW(x, n)
#define kmalloc_obj(x, ...) ORACLE_NEW(x, 1)
#define kmalloc_objs(x, n, ...) ORACLE_NEW(x, n)

#define field_get(m, v) (((v) & (m)) >> __builtin_ctzll(m))
#define FIELD_GET_SIGNED(m, v) \
	((int)((((v) & (m)) >> __builtin_ctzll(m)) << (32 - __builtin_popcountll(m))) >> \
	 (32 - __builtin_popcountll(m)))
