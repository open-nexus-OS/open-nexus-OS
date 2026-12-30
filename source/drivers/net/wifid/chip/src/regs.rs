// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2020  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: the registers used here, in Rust)
//
// Derived from drivers/net/wireless/realtek/rtw89/reg.h at commit
// ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its BSD-3-Clause option (ADR-0116).

//! The chip's registers this crate uses, by the names of the source it derives from. A register the
//! source has no name for is named by its unit and address.

pub const SYS_ISO_CTRL: u32 = 0x0000;
pub const PWC_EV2EF_B15: u32 = 1 << 15;
pub const PWC_EV2EF_B14: u32 = 1 << 14;
pub const ISO_EB2CORE: u32 = 1 << 8;

pub const SYS_FUNC_EN: u32 = 0x0002;
pub const FEN_BB_GLB_RSTN: u8 = 1 << 1;
pub const FEN_BBRSTB: u8 = 1 << 0;

pub const SYS_PW_CTRL: u32 = 0x0004;
pub const DIS_WLBT_PDNSUSEN_SOPC: u32 = 1 << 18;
pub const RDY_SYSPWR: u32 = 1 << 17;
pub const EN_WLON: u32 = 1 << 16;
pub const AFSM_PCIE_SUS_EN: u32 = 1 << 12;
pub const AFSM_WLSUS_EN: u32 = 1 << 11;
pub const APFM_SWLPS: u32 = 1 << 10;
pub const APFN_ONMAC: u32 = 1 << 8;

pub const SYS_CLK_CTRL: u32 = 0x0008;
pub const CPU_CLK_EN: u32 = 1 << 14;

pub const SYS_ADIE_PAD_PWR_CTRL: u32 = 0x0018;
pub const SYM_PADPDN_WL_PTA_1P3: u32 = 1 << 6;
pub const SYM_PADPDN_WL_RFC_1P3: u32 = 1 << 5;

pub const AFE_LDO_CTRL: u32 = 0x0020;
pub const AON_OFF_PC_EN: u32 = 1 << 23;

pub const HCI_OPT_CTRL: u32 = 0x0074;
pub const WAKE_CTRL: u32 = 1 << 5;

pub const PLATFORM_ENABLE: u32 = 0x0088;
pub const APB_WRAP_EN: u32 = 1 << 2;
pub const WCPU_EN: u32 = 1 << 1;
pub const PLATFORM_EN: u32 = 1 << 0;

pub const WLLPS_CTRL: u32 = 0x0090;
pub const DIS_WLBT_LPSEN_LOPC: u32 = 1 << 1;

pub const SCOREBOARD: u32 = 0x00AC;
pub const NOTIFY_TP_MAJOR: u8 = 0x81;

pub const PMC_DBG_CTRL2: u32 = 0x00CC;
pub const SYSON_DIS_PMCR_AX_WRMSK: u32 = 1 << 2;

/// The chip's cut in bits 15..12.
pub const SYS_CFG1: u32 = 0x00F0;

pub const HALT_H2C_CTRL: u32 = 0x0160;
pub const HALT_C2H_CTRL: u32 = 0x0164;
pub const HALT_H2C: u32 = 0x0168;
pub const HALT_C2H: u32 = 0x016C;

pub const HIMR0: u32 = 0x01A0;
pub const HALT_C2H_INT_EN: u32 = 1 << 21;
pub const HISR0: u32 = 0x01A4;

pub const WCPU_FW_CTRL: u32 = 0x01E0;
pub const FWDL_STS_SHIFT: u32 = 5;
pub const FWDL_STS_MASK: u32 = 0b111 << FWDL_STS_SHIFT;
pub const FWDL_PATH_RDY: u32 = 1 << 2;
pub const H2C_PATH_RDY: u32 = 1 << 1;
pub const WCPU_FWDL_EN: u32 = 1 << 0;

pub const BOOT_REASON: u32 = 0x01E6;
pub const BOOT_REASON_MASK: u16 = 0b111;
pub const LDM: u32 = 0x01E8;
pub const UDM1: u32 = 0x01F4;

pub const SPS_DIG_ON_CTRL0: u32 = 0x0200;
pub const REG_ZCDC_H_MASK: u32 = 0b11 << 17;
pub const OCP_L1_MASK: u32 = 0b111 << 13;

pub const WLAN_XTAL_SI_CTRL: u32 = 0x0270;
pub const WL_XTAL_SI_CMD_POLL: u32 = 1 << 31;
pub const XTAL_SI_READ: u32 = 1 << 24;

pub const EECS_EESK_FUNC_SEL: u32 = 0x02D8;
pub const PINMUX_EESK_FUNC_SEL_MASK: u32 = 0xF0;
pub const PINMUX_EESK_FUNC_SEL_BT_LOG: u32 = 1 << 4;

pub const WLRF_CTRL: u32 = 0x02F0;
pub const AFC_AFEDIG: u32 = 1 << 17;

/// Whether the MAC's power is on, bits 9..8.
pub const IC_PWR_STATE: u32 = 0x03F0;
pub const WLMAC_PWR_STE_MASK: u32 = 0b11 << 8;

pub const SPS_DIG_OFF_CTRL0: u32 = 0x0400;
pub const C3_L1_MASK: u32 = 0b11 << 4;
pub const C1_L1_MASK: u32 = 0b11;

pub const SEC_CTRL: u32 = 0x0C00;
pub const SEC_IDMEM_SIZE_CONFIG_MASK: u32 = 0b11 << 16;

pub const PHYREG_SET: u32 = 0x8040;
pub const PHYREG_SET_XYN_CYCLE: u8 = 0xE;

pub const HCI_FUNC_EN: u32 = 0x8380;
pub const HCI_RXDMA_EN: u32 = 1 << 1;
pub const HCI_TXDMA_EN: u32 = 1 << 0;

pub const DMAC_FUNC_EN: u32 = 0x8400;
pub const MAC_FUNC_EN: u32 = 1 << 30;
pub const DMAC_FUNC_EN_BIT: u32 = 1 << 29;
pub const DLE_WDE_EN: u32 = 1 << 26;
pub const DLE_PLE_EN: u32 = 1 << 23;
pub const PKT_BUF_EN: u32 = 1 << 22;
pub const DISPATCHER_EN: u32 = 1 << 18;
/// Every function of the DMA side the power-on switches on (bits 30..15).
pub const DMAC_FUNC_ALL: u32 = 0x7FFF_8000;

/// Every unit of it but the two buffers, which follow with their split.
pub const DMAC_FUNC_RUNNING: u32 = 0xFB7D_0000;

pub const DMAC_CLK_EN: u32 = 0x8404;
/// The same for the clocks.
pub const DMAC_CLK_RUNNING: u32 = 0x0B1F_0000;
pub const DLE_WDE_CLK_EN: u32 = 1 << 26;
pub const DLE_PLE_CLK_EN: u32 = 1 << 23;
pub const DISPATCHER_CLK_EN: u32 = 1 << 18;

pub const DISPATCHER_8814: u32 = 0x8814;
pub const RXAGG_0: u32 = 0x8900;
/// Gathering on, stored in the chip; at most 32 x 32 us, 0x43 pages.
pub const RXAGG_0_GATHER: u32 = 0xC000_2043;
pub const RXAGG_1: u32 = 0x8904;
pub const RXAGG_1_GATHER: u32 = 0x0106;
pub const RXDMA_SETTING: u32 = 0x8908;
pub const DISPATCHER_8918: u32 = 0x8918;

pub const HCI_FC_CTRL: u32 = 0x8A00;
pub const HCI_FC_CH12_EN: u32 = 1 << 3;
pub const HCI_FC_MODE_SHIFT: u32 = 1;
pub const HCI_FC_EN: u32 = 1 << 0;
/// Mode and every "full" condition.
pub const HCI_FC_MIX_MASK: u32 = 0xFF6;
pub const CH_PAGE_CTRL: u32 = 0x8A04;
pub const ACH0_PAGE_CTRL: u32 = 0x8A10;
pub const CH8_PAGE_CTRL: u32 = 0x8A30;
pub const PUB_PAGE_CTRL1: u32 = 0x8A90;
pub const PUB_PAGE_CTRL2: u32 = 0x8A94;
pub const WP_PAGE_CTRL1: u32 = 0x8AA0;
pub const WP_PAGE_CTRL2: u32 = 0x8AA4;

pub const WDE_PKTBUF_CFG: u32 = 0x8C08;
pub const PLE_PKTBUF_CFG: u32 = 0x9008;
pub const DLE_FREE_PAGE_NUM_MASK: u32 = 0x1FFF << 16;
pub const DLE_START_BOUND_MASK: u32 = 0x3F << 8;
pub const DLE_PAGE_SEL_MASK: u32 = 0b11;
pub const WDE_QTA0_CFG: u32 = 0x8C40;
pub const WDE_INI_STATUS: u32 = 0x8D00;
pub const PLE_QTA0_CFG: u32 = 0x9040;
pub const PLE_INI_STATUS: u32 = 0x9100;
/// The queue manager's and the buffer manager's "ready" of either.
pub const DLE_INI_RDY: u32 = 0b11;

pub const CMAC_FUNC_EN: u32 = 0xC000;
/// The air side: enable, transmit, receive, its registers' clock, the units behind them.
pub const CMAC_FUNC_ALL: u32 = 0x7000_803F;
pub const CMAC_CRPRT: u32 = 1 << 31;

pub const WDRLS_CFG: u32 = 0x9408;
pub const WDRLS_MODE_MASK: u32 = 0b11;
/// A transmit's report is stored and forwarded.
pub const RPR_MODE_STF: u32 = 1;
pub const RLSRPT0_CFG0: u32 = 0x9410;
pub const RLSRPT0_FLTR_MAP_MASK: u32 = 0xF << 24;
pub const RLSRPT0_CFG1: u32 = 0x9414;
/// How many reports, how long at most.
pub const RLSRPT0_AGG_MASK: u32 = 0x00FF_00FF;

pub const MPDU_PROC: u32 = 0x9C00;
pub const A_ICV_ERR: u32 = 1 << 1;
pub const APPEND_FCS: u32 = 1 << 0;
pub const ACTION_FWD0: u32 = 0x9C04;
pub const TF_FWD: u32 = 0x9C14;
pub const CUT_AMSDU_CTRL: u32 = 0x9C40;

pub const SEC_ENG_CTRL: u32 = 0x9D00;
pub const TX_PARTIAL_MODE: u32 = 1 << 11;
/// The cipher units' clocks: CCMP/GCMP, WAPI, WEP and TKIP.
pub const SEC_CLOCKS: u32 = 0b111 << 8;
/// Group frames, protected management frames of one station and of the group.
pub const SEC_GROUP: u32 = 0b1111 << 2;
pub const SEC_RX_DEC: u32 = 1 << 1;
pub const SEC_TX_ENC: u32 = 1 << 0;
pub const SEC_MPDU_PROC: u32 = 0x9D04;
pub const APPEND_ICV: u32 = 1 << 1;
pub const APPEND_MIC: u32 = 1 << 0;

pub const SS_CTRL: u32 = 0x9E10;
pub const SS_INIT_DONE: u32 = 1 << 31;
pub const SS_WARM_INIT_FLG: u32 = 1 << 29;
pub const SS_NONEMPTY_SS2FINFO_EN: u32 = 1 << 28;
pub const SS_EN: u32 = 1 << 0;

pub const CMAC_CLK_EN: u32 = 0xC004;
/// The air side's clock and those of the units [`CMAC_FUNC_ALL`] switches on.
pub const CMAC_CLK_ALL: u32 = 0x4000_003F;

pub const TX_SUB_CARRIER_VALUE: u32 = 0xC088;
pub const TXSC_MASK: u32 = 0xFFF;
pub const PTCL_RRSR1: u32 = 0xC090;
pub const RRSR_RATE_EN_MASK: u32 = 0xF << 8;
pub const RRSR_OFDM_CCK_EN: u32 = 3;

pub const SCHEDULER_C326: u32 = 0xC326;
pub const PREBKF_CFG_1: u32 = 0xC33C;
pub const SIFS_MACTXEN_T1_MASK: u32 = 0x7F;
pub const CCA_CFG_0: u32 = 0xC340;
pub const BTCCA_EN: u32 = 1 << 5;
pub const CCA_CONTROL: u32 = 0xC390;
/// Before a triggered answer, after a short gap, in contention: the other radio, the primary
/// channel, in contention also the secondary ones and what frames reserved.
pub const CCA_CHECKED: u32 = 0x7121_00FF;
/// The rest of its checks.
pub const CCA_NOT_CHECKED: u32 = 0x8E1E_0100;
pub const SCH_EXT_CTRL: u32 = 0xC3FC;
pub const PORT_RST_TSF_ADV: u32 = 1 << 1;

pub const PTCL_COMMON_SETTING_0: u32 = 0xC600;
pub const PTCL_TRIGGER_SS_MASK: u8 = 0b111 << 2;
pub const CMAC_TX_MODES: u8 = 0b11;
pub const PROTOCOL_C604: u32 = 0xC604;
pub const PROTOCOL_C60C: u32 = 0xC60C;
pub const AMPDU_AGG_LIMIT: u32 = 0xC610;
pub const AMPDU_MAX_TIME_MASK: u32 = 0xFF << 24;
pub const AGG_LEN_HT_0: u32 = 0xC614;
pub const AGG_LEN_VHT_0: u32 = 0xC618;
pub const AMPDU_MAX_LEN_VHT_MASK: u32 = 0xF_FFFF;
pub const PTCLRPT_FULL_HDL: u32 = 0xC660;
pub const SPE_RPT_PATH_MASK: u8 = 0b11 << 4;
pub const FWD_TO_WLCPU: u8 = 1;

pub const RXDMA_CTRL_0: u32 = 0xC804;
pub const RX_FULL_MODE: u8 = 0x3F;

pub const TCR0: u32 = 0xCA00;
pub const TCR_UDF_THSD_MASK: u32 = 0x7F << 16;
pub const TXD_FIFO_CTRL: u32 = 0xCA1C;
pub const TXDFIFO_THRE_MASK: u32 = 0xFF << 8;

pub const RSP_CHK_SIG: u32 = 0xCC00;
pub const RSP_CHK_NAV: u32 = 0b111 << 19;
pub const TRXPTCL_RESP_0: u32 = 0xCC04;
pub const RSP_CHK_CCA: u32 = 0b11_1111 << 23;
pub const WMAC_SPEC_SIFS_MASK: u32 = 0xFFFF;
pub const TRXPTCL_RRSR_CTL_0: u32 = 0xCC08;
pub const TRXPTCL_CC0C: u32 = 0xCC0C;
pub const MAC_LOOPBACK: u32 = 0xCC20;
pub const MACLBK_EN: u32 = 1 << 0;
pub const WMAC_NAV_CTL: u32 = 0xCC80;
pub const WMAC_NAV_ON: u32 = 1 << 26 | 0b11 << 16;
pub const WMAC_NAV_UPPER_MASK: u32 = 0xFF << 8;
pub const RXTRIG_TEST_USER_2: u32 = 0xCCB0;
pub const RXTRIG_FCSCHK_EN: u32 = 1 << 20;

pub const RCR: u32 = 0xCE00;
pub const CH_EN_MASK: u8 = 0xF;
pub const DLK_PROTECT_CTL: u32 = 0xCE02;
pub const RX_DLK_TIME_MASK: u16 = 0xFFF0;
pub const RX_DLK_RST_EN: u16 = 1 << 1;
pub const PLCP_HDR_FLTR: u32 = 0xCE04;
/// The headers' checksums, but not that of a VHT frame's second part.
pub const PLCP_CHECKS: u16 = 0x6F;
pub const RX_FLTR_OPT: u32 = 0xCE20;
/// Frames to this station, broadcast, multicast, beacons of its network, power management, ranging
/// requests; at most 22 x 512 bytes; the first of the users' filters.
pub const RX_FILTER: u32 = 1 << 27 | 22 << 16 | 0x44BE;
/// Those of its bits that ask for this station or its network.
pub const RX_FILTER_OWN: u32 = 0x86;
pub const CTRL_FLTR: u32 = 0xCE24;
pub const MGNT_FLTR: u32 = 0xCE28;
pub const DATA_FLTR: u32 = 0xCE2C;
/// Every kind of the filter's frames to the host: two bits a kind, 0 drops it.
pub const TO_HOST: u32 = 0x5555_5555;
/// The management frames a station reads: not what is said to an access point (kinds 0, 2 and 4:
/// asking to join, to join again, who is there), nor what networks without one say (9).
pub const TO_STATION: u32 = TO_HOST & !(0b11 | 0b11 << 4 | 0b11 << 8 | 0b11 << 18);
pub const ADDR_CAM_CTRL: u32 = 0xCE34;
pub const ADDR_CAM_RANGE_MASK: u32 = 0xFF << 16;
pub const ADDR_CAM_CLR: u32 = 1 << 8;
pub const ADDR_CAM_EN: u32 = 1 << 0;
pub const RESPBA_CAM_CTRL: u32 = 0xCE3C;
pub const BACAM_RST_MASK: u32 = 0b11;
pub const BACAM_RST_ALL: u32 = 2;
pub const SSN_SEL: u8 = 1 << 2;
pub const RX_SR_CTRL: u32 = 0xCE4A;
pub const BSSID_SRC_CTRL: u32 = 0xCE4B;
pub const PLCP_SRC_EN: u8 = 1 << 0;

/// The arbiter between the chip's two radios, and the pins it can use instead.
pub const GPIO_MUXCFG: u32 = 0x0040;
pub const ENBT: u32 = 1 << 5;
pub const BTMODE_MASK: u32 = 0b11 << 6;
pub const SYS_SDIO_CTRL: u32 = 0x0070;
/// This radio decides who has the antenna.
pub const LTE_MUX_CTRL_PATH: u32 = 1 << 26;
pub const RSP_CHK_BTCCA: u32 = 1 << 25;
pub const BTCCA_BRK_TXOP_EN: u32 = 1 << 9;
pub const BT_PLT: u32 = 0xC67C;
pub const PLT_EN: u32 = 1 << 8;
pub const RX_PLT_GNT_WL: u32 = 1 << 4;
pub const TX_PLT_GNT_WL: u32 = 1 << 0;
pub const WL_PRI_MSK: u32 = 0xDA10;
pub const PTA_WL_PRI_MASK_BCNQ: u32 = 1 << 8;
pub const BTC_FUNC_EN: u32 = 0xDA20;
pub const PTA_WL_TX_EN: u32 = 1 << 1;
pub const BTC_BREAK_TABLE: u32 = 0xDA2C;
pub const BTC_BT_COEX_MSK_TABLE: u32 = 0xDA30;
pub const BTC_PRI_MASK_TX_RESP: u32 = 1 << 3;
pub const BT_COEX_CFG_2: u32 = 0xDA34;
pub const GNT_BT_POLARITY: u32 = 1 << 8;
pub const CSR_MODE: u32 = 0xDA40;
pub const BT_CNT_RST: u32 = 1 << 16;
pub const WL_ACT_MSK: u32 = 1 << 3;
pub const STATIS_BT_EN: u32 = 1 << 2;
pub const TDMA_MODE: u32 = 0xDA4C;
pub const RTK_BT_ENABLE: u32 = 1 << 0;
pub const BT_COEX_CFG_5: u32 = 0xDA6C;
pub const BT_RPT_SAMPLE_RATE_MASK: u32 = 0x3F;
/// The way to the arbiter's own registers: a command with the register, a word each way.
pub const LTE_CTRL: u32 = 0xDAF0;
pub const LTE_READ: u32 = 0x800F_0000;
pub const LTE_WRITE: u32 = 0xC00F_0000;
pub const LTE_READY: u32 = 1 << 29;
pub const LTE_WDATA: u32 = 0xDAF4;
pub const LTE_RDATA: u32 = 0xDAF8;
/// Who has the antenna, set by hand.
pub const LTE_SW_CFG_1: u32 = 0x0038;
/// This radio on both paths, at the radio and at the baseband; the other one nowhere.
pub const GRANT_THIS: u32 = 0x7700_7700;
pub const LTE_SW_CFG_2: u32 = 0x003C;
pub const WL_RX_CTRL: u32 = 1 << 8;

/// The firmware's mailbox: four words each way, a byte that says they are there, their counters.
pub const H2CREG_DATA0: u32 = 0x8140;
pub const C2HREG_DATA0: u32 = 0x8150;
pub const H2CREG_CTRL: u32 = 0x8160;
pub const C2HREG_CTRL: u32 = 0x8164;
pub const UDM1_HALMAC_H2C_DEQ_CNT_MASK: u32 = 0xF << 8;
pub const UDM1_HALMAC_C2H_ENQ_CNT_MASK: u32 = 0xF << 12;

/// The store of what the factory wrote. Its content is this chip's identity.
pub const EFUSE_CTRL: u32 = 0x0030;
pub const EF_RDY: u32 = 1 << 29;
pub const EF_ADDR_SHIFT: u32 = 16;

/// What goes to the host with a frame.
pub const HW_RPT_FWD: u32 = 0x9C18;
pub const FWD_PPDU_STAT_MASK: u32 = 0b11;
pub const FWD_TO_HOST: u32 = 1;
pub const PPDU_STAT: u32 = 0xCE40;
pub const PPDU_STAT_RPT_CRC32: u32 = 1 << 5;
/// Only of frames whose first address the receiver takes: ours, a group's, everybody's.
pub const PPDU_STAT_RPT_A1M: u32 = 1 << 4;
pub const APP_PLCP_HDR_RPT: u32 = 1 << 3;
pub const APP_MAC_INFO_RPT: u32 = 1 << 1;
pub const PPDU_STAT_RPT_EN: u32 = 1 << 0;

/// The air side's idea of the channel, and its queues.
pub const WMAC_RFMOD: u32 = 0xC010;
pub const WMAC_RFMOD_MASK: u32 = 0b11;
pub const CTN_TXEN: u32 = 0xC348;
pub const TXRATE_CHK: u32 = 0xC628;
pub const BAND_MODE: u32 = 1 << 4;
pub const RTS_LIMIT_IN_OFDM6: u32 = 1 << 1;
pub const CHECK_CCK_EN: u32 = 1 << 0;

/// The first port: a station's clock and what it does around its network's beacons.
pub const PORT_CFG_P0: u32 = 0xC400;
pub const BRK_SETUP: u32 = 1 << 16;
pub const TBTT_PROHIB_EN: u32 = 1 << 13;
pub const BCNTX_EN: u32 = 1 << 12;
pub const NET_TYPE_MASK: u32 = 0b11 << 10;
pub const TSFTR_RST: u32 = 1 << 5;
pub const RX_BSSID_FIT_EN: u32 = 1 << 4;
pub const TSF_UDT_EN: u32 = 1 << 3;
pub const PORT_FUNC_EN: u32 = 1 << 2;
pub const TXBCN_RPT_EN: u32 = 1 << 1;
pub const RXBCN_RPT_EN: u32 = 1 << 0;
pub const TBTT_PROHIB_P0: u32 = 0xC404;
/// How long nothing is sent, and the time to get ready.
pub const TBTT_AROUND_MASK: u32 = 0xFFF << 16 | 0xFF;
pub const BCN_AREA_P0: u32 = 0xC408;
pub const BCN_MSK_AREA_MASK: u32 = 0xFFF << 16;
pub const BCNERLYINT_CFG_P0: u32 = 0xC40C;
pub const TBTTERLY_MASK: u32 = 0xFFF << 16;
pub const BCNERLY_MASK: u32 = 0xFFF;
pub const TBTT_AGG_P0: u32 = 0xC410;
pub const TBTT_AGG_NUM_MASK: u32 = 0xFF << 24;
pub const BCN_SPACE_CFG_P0: u32 = 0xC414;
pub const BCN_SPACE_MASK: u32 = 0xFFFF;
pub const BCN_ERR_FLAG_P0: u32 = 0xC424;
pub const DTIM_NUM_MASK: u32 = 0xFF << 24;
pub const BCN_CNT_TMR_P0: u32 = 0xC434;
pub const MBSSID_CTRL: u32 = 0xC568;
pub const P0MB_ALL_MASK: u32 = 0xFF_FFFE;
pub const P0MB_HGQ_WINDOW_CFG_0: u32 = 0xC590;
pub const MBSSID_DROP_0: u32 = 0xC63C;
pub const PORT_DROP_P0: u32 = 1 << 16 | 1 << 0;
pub const PTCL_BSS_COLOR_0: u32 = 0xC6A0;
pub const BSS_COLOR_P0: u32 = 0x3F;
pub const MD_TSFT_STMP_CTL: u32 = 0xCA08;
pub const UPD_HGQMD: u32 = 1 << 1;
pub const UPD_TIMIE: u32 = 1 << 0;
pub const BCN_PSR_RPT_P0: u32 = 0xCE84;
pub const BCAID_P0_MASK: u32 = 0x7FF;

/// The chip's memories behind one window: what it shows, and the window.
pub const FILTER_MODEL_ADDR: u32 = 0x0C04;
pub const INDIR_ACCESS_ENTRY: u32 = 0x4_0000;

/// The transmit power unit.
pub const PWR_RATE_CTRL: u32 = 0xD200;
pub const PWR_REF: u32 = 0x3_FFFF << 10;
pub const PWR_RATE_OFST_CTRL: u32 = 0xD204;
pub const PWR_COEXT_CTRL: u32 = 0xD220;
pub const PWR_UL_CTRL0: u32 = 0xD240;
pub const PWR_UL_CTRL2: u32 = 0xD248;
pub const PWR_UL_CFO_MASK: u32 = 0b111;
pub const PWR_UL_TB_CTRL: u32 = 0xD288;
pub const PWR_UL_TB_CTRL_EN: u32 = 1 << 31;
pub const PWR_UL_TB_1T: u32 = 0xD28C;
pub const PWR_UL_TB_2T: u32 = 0xD290;
pub const PWR_UL_TB_MASK: u32 = 0x1F;
pub const PWR_BY_RATE: u32 = 0xD2C0;
pub const PWR_LMT: u32 = 0xD2EC;
pub const PWR_RU_LMT: u32 = 0xD33C;
pub const PWR_MACID_LMT_TABLE0: u32 = 0xD36C;
pub const PWR_MACID_LMT_TABLE127: u32 = 0xD568;

/// Which errors of which unit the firmware hears of, as recorded: the DMA side unit by unit, the
/// air side, then the two masks over all of them.
pub const ERROR_MASKS: [(u32, u32); 26] = [
    (0x9430, 0xFFFF_FFEF), // the descriptors' release
    (0x9D1C, 0x0000_0118), // the ciphers
    (0x9BF4, 0),           // frames out
    (0x9CF4, 0),           // frames in
    (0x9EF0, 0x0000_0007), // the station scheduler
    (0x9F1C, 0x0000_FDF1), // the transmit control, both halves
    (0x9F2C, 0x0000_FFF3),
    (0x8C38, 0xBFFF_FFFF), // the descriptors' buffer
    (0x9038, 0xFFFF_FFDF), // the payload's buffer
    (0x9A20, 0x0000_00FF), // packets in
    (0x8850, 0xCC00_0161), // the dispatcher: the host's, the processor's, the others
    (0x8854, 0x0400_0062),
    (0x8858, 0),
    (0x9840, 0xFFFF_FFFF), // the processor's port
    (0x960C, 0x0000_FFFF), // the baseband's reports
    (0x962C, 0x0000_FF00),
    (0x963C, 0x0000_FFFF),
    (0x966C, 0x0000_FFFF),
    (0xC800, 0x0000_C001), // the air side's DMA
    (0xC6C0, 0x10FF_20FF), // its protocol
    (0xC3E8, 0x0000_0001), // its scheduler
    (0xCEF4, 0x000E_4000), // its receiver
    (0xCCEC, 0x0000_07A0), // its transmitter
    (0xCCFC, 0x0001_0007), // the way to the baseband
    (0x8520, 0xFFFF_FFFF),
    (0xC160, 0xFFFF_FFFF),
];
