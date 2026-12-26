/* SPDX-License-Identifier: BSD-3-Clause */
/* Copyright 2026 Open Nexus OS Contributors */
/* In place of the reference's own: no lamp here. */
#pragma once
struct rtw89_dev;
static inline int rtw89_led_init(struct rtw89_dev *dev)
{
	return 0;
}
static inline void rtw89_led_deinit(struct rtw89_dev *dev)
{
}
