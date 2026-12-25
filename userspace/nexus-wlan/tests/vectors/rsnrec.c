/*
 * Records a WPA2 key handshake and one group rekey between the authenticator and the supplicant
 * of an independent implementation (hostap 2.12, BSD), in one process, with synthetic names,
 * addresses and passphrase. See README.md beside this file for how it is built.
 *
 * Copyright 2026 Open Nexus OS Contributors
 * SPDX-License-Identifier: Apache-2.0
 */
#include "utils/includes.h"
#include "utils/common.h"
#include "utils/eloop.h"
#include "crypto/sha1.h"
#include "common/ieee802_11_defs.h"
#include "ap/wpa_auth.h"
#include "rsn_supp/wpa.h"

const struct wpa_driver_ops *const wpa_drivers[] = { NULL };

struct msg { struct msg *next; int to_auth; size_t len; u8 data[]; };

struct rec {
	int mgmt_mic, akm;
	u8 aa[ETH_ALEN], spa[ETH_ALEN], pmk[PMK_LEN];
	struct wpa_auth_callbacks cb;
	struct wpa_authenticator *group;
	struct wpa_state_machine *auth;
	struct wpa_sm *supp;
	u8 sta_ie[80]; size_t sta_ie_len;
	u8 ap_ie[80]; size_t ap_ie_len;
	int rekeyed;
};

static void hex(const char *tag, const u8 *d, size_t n)
{
	size_t i;
	printf("%s ", tag);
	for (i = 0; i < n; i++)
		printf("%02x", d[i]);
	printf("\n");
}

static void deliver(void *ed, void *ud)
{
	struct rec *r = ed;
	struct msg *m = ud;

	if (m->to_auth)
		wpa_receive(r->group, r->auth, m->data, m->len);
	else
		wpa_sm_rx_eapol(r->supp, r->aa, m->data, m->len, FRAME_ENCRYPTION_UNKNOWN);
	os_free(m);
}

static int queue(struct rec *r, int to_auth, const u8 *d, size_t n)
{
	struct msg *m = os_zalloc(sizeof(*m) + n);

	if (!m)
		return -1;
	m->to_auth = to_auth;
	m->len = n;
	os_memcpy(m->data, d, n);
	hex(to_auth ? "sta" : "ap", d, n);
	return eloop_register_timeout(0, 1000, deliver, r, m);
}

static int auth_send(void *ctx, const u8 *a, const u8 *d, size_t n, int enc)
{
	return queue(ctx, 0, d, n);
}

static int supp_send(void *ctx, const u8 *dest, u16 proto, const u8 *d, size_t n)
{
	return queue(ctx, 1, d, n);
}

static const u8 *auth_psk(void *ctx, const u8 *a, const u8 *p, const u8 *prev, size_t *n, int *vlan)
{
	struct rec *r = ctx;
	if (vlan)
		*vlan = 0;
	if (n)
		*n = PMK_LEN;
	return prev ? NULL : r->pmk;
}

static int auth_key(void *ctx, int vlan, enum wpa_alg alg, const u8 *a, int idx, u8 *key,
		    size_t n, enum key_flag f)
{
	return 0;
}

static int auth_seq(void *ctx, const u8 *a, int idx, u8 *seq)
{
	os_memset(seq, 0, 8);
	seq[0] = idx >= 4 ? 0x21 : 0x57;
	seq[1] = idx >= 4 ? 0x00 : 0x13;
	return 0;
}

static int auth_each(void *ctx, int (*cb)(struct wpa_state_machine *, void *), void *c)
{
	struct rec *r = ctx;
	return cb(r->auth, c);
}

static int auth_eapol_get(void *ctx, const u8 *a, wpa_eapol_variable v)
{
	return v == WPA_EAPOL_keyRun || v == WPA_EAPOL_keyAvailable ? 1 : -1;
}

static int auth_flags(void *ctx, u64 *a, u64 *b)
{
	if (a)
		*a = 0;
	if (b)
		*b = 0;
	return 0;
}

static void auth_log(void *ctx, const u8 *a, logger_level l, const char *t)
{
	fprintf(stderr, "auth: %s\n", t);
}

static void stop(void *ed, void *ud) { eloop_terminate(); }

static int supp_key(void *ctx, int link, enum wpa_alg alg, const u8 *a, int idx, int tx,
		    const u8 *seq, size_t sn, const u8 *key, size_t n, enum key_flag f)
{
	struct rec *r = ctx;
	char tag[64];

	if (alg == WPA_ALG_NONE)
		return 0;
	snprintf(tag, sizeof(tag), "key %s %d", f & KEY_FLAG_PAIRWISE ? "pair" :
		 alg == WPA_ALG_BIP_CMAC_128 ? "mgmt" : "group", idx);
	hex(tag, key, n);
	hex("seq", seq, sn);
	if (!(f & KEY_FLAG_PAIRWISE) && !r->rekeyed &&
	    (alg == WPA_ALG_BIP_CMAC_128 || !r->mgmt_mic)) {
		r->rekeyed = 1;
		eloop_register_timeout(1, 500000, stop, r, NULL);
	}
	return 0;
}

static int supp_bssid(void *ctx, u8 *b) { os_memcpy(b, ((struct rec *) ctx)->aa, 6); return 0; }
static void supp_state(void *ctx, enum wpa_states s) { }
static enum wpa_states supp_get(void *ctx) { return WPA_COMPLETED; }
static int supp_prot(void *ctx, const u8 *a, int p, int k) { return 0; }
static void supp_cancel(void *ctx) { }
static void *supp_net(void *ctx) { return (void *) 1; }
static void supp_deauth(void *ctx, u16 reason) { printf("deauth %d\n", reason); }

static int supp_beacon(void *ctx)
{
	struct rec *r = ctx;
	return wpa_sm_set_ap_rsn_ie(r->supp, r->ap_ie, r->ap_ie_len);
}

static u8 *supp_alloc(void *ctx, u8 type, const void *d, u16 n, size_t *mn, void **pos)
{
	struct ieee802_1x_hdr *h;

	*mn = sizeof(*h) + n;
	h = os_zalloc(*mn);
	if (!h)
		return NULL;
	h->version = 2;
	h->type = type;
	h->length = host_to_be16(n);
	if (d)
		os_memcpy(h + 1, d, n);
	if (pos)
		*pos = h + 1;
	return (u8 *) h;
}

static int run(const char *name, int mfp, int akm)
{
	static const char ssid[] = "test-net", pass[] = "synthetic-passphrase-1";
	struct wpa_auth_config conf;
	struct wpa_sm_ctx *ctx = os_zalloc(sizeof(*ctx));
	struct rec r;
	const u8 *ie;
	size_t n;

	os_memset(&r, 0, sizeof(r));
	r.mgmt_mic = mfp;
	r.akm = akm;
	os_memcpy(r.aa, "\x02\x00\x00\x00\x00\xa1", 6);
	os_memcpy(r.spa, "\x02\x00\x00\x00\x00\x51", 6);
	pbkdf2_sha1(pass, (const u8 *) ssid, os_strlen(ssid), 4096, r.pmk, PMK_LEN);
	eloop_init();

	os_memset(&conf, 0, sizeof(conf));
	conf.wpa = 2;
	conf.wpa_key_mgmt = akm;
	conf.wpa_pairwise = conf.rsn_pairwise = conf.wpa_group = WPA_CIPHER_CCMP;
	conf.ieee80211w = mfp;
	conf.group_mgmt_cipher = WPA_CIPHER_AES_128_CMAC;
	conf.eapol_version = 2;
	conf.wpa_group_update_count = conf.wpa_pairwise_update_count = 4;
	conf.disable_pmksa_caching = 1;
	conf.wpa_group_rekey = 1; /* seconds: one rekey before the run stops */
	os_memcpy(conf.ssid, ssid, os_strlen(ssid));
	conf.ssid_len = os_strlen(ssid);
	r.cb.logger = auth_log;
	r.cb.send_eapol = auth_send;
	r.cb.get_psk = auth_psk;
	r.cb.set_key = auth_key;
	r.cb.get_seqnum = auth_seq;
	r.cb.for_each_sta = auth_each;
	r.cb.get_eapol = auth_eapol_get;
	r.cb.get_drv_flags = auth_flags;
	r.group = wpa_init(r.aa, &conf, &r.cb, &r);
	if (!r.group || wpa_init_keys(r.group) < 0)
		return 1;
	ie = wpa_auth_get_wpa_ie(r.group, &n);
	os_memcpy(r.ap_ie, ie, n);
	r.ap_ie_len = n;

	ctx->ctx = ctx->msg_ctx = &r;
	ctx->set_state = supp_state;
	ctx->get_state = supp_get;
	ctx->get_bssid = supp_bssid;
	ctx->ether_send = supp_send;
	ctx->get_beacon_ie = supp_beacon;
	ctx->alloc_eapol = supp_alloc;
	ctx->set_key = supp_key;
	ctx->mlme_setprotection = supp_prot;
	ctx->cancel_auth_timeout = supp_cancel;
	ctx->get_network_ctx = supp_net;
	ctx->deauthenticate = supp_deauth;
	r.supp = wpa_sm_init(ctx);
	wpa_sm_set_own_addr(r.supp, r.spa);
	wpa_sm_set_param(r.supp, WPA_PARAM_RSN_ENABLED, 1);
	wpa_sm_set_param(r.supp, WPA_PARAM_PROTO, WPA_PROTO_RSN);
	wpa_sm_set_param(r.supp, WPA_PARAM_PAIRWISE, WPA_CIPHER_CCMP);
	wpa_sm_set_param(r.supp, WPA_PARAM_GROUP, WPA_CIPHER_CCMP);
	wpa_sm_set_param(r.supp, WPA_PARAM_KEY_MGMT, akm);
	if (mfp)
		wpa_sm_set_param(r.supp, WPA_PARAM_MGMT_GROUP, WPA_CIPHER_AES_128_CMAC);
	wpa_sm_set_param(r.supp, WPA_PARAM_MFP, mfp);
	wpa_sm_set_ap_rsn_ie(r.supp, r.ap_ie, r.ap_ie_len);
	wpa_sm_set_pmk(r.supp, r.pmk, PMK_LEN, NULL, NULL);
	r.sta_ie_len = sizeof(r.sta_ie);
	if (wpa_sm_set_assoc_wpa_ie_default(r.supp, r.sta_ie, &r.sta_ie_len) < 0)
		return 2;

	printf("case %s\nname %s\npassphrase %s\n", name, ssid, pass);
	hex("pmk", r.pmk, PMK_LEN);
	hex("aa", r.aa, 6);
	hex("spa", r.spa, 6);
	hex("ap-rsne", r.ap_ie, r.ap_ie_len);
	hex("sta-rsne", r.sta_ie, r.sta_ie_len);

	r.auth = wpa_auth_sta_init(r.group, r.spa, NULL);
	n = wpa_validate_wpa_ie(r.group, r.auth, 2412, r.sta_ie, r.sta_ie_len, NULL, 0, NULL, 0,
				NULL, 0, NULL, false);
	if (n != WPA_IE_OK)
		return 3;
	wpa_sm_notify_assoc(r.supp, r.aa);
	wpa_auth_sm_event(r.auth, WPA_ASSOC);
	wpa_auth_sta_associated(r.group, r.auth);
	eloop_run();
	printf("end\n");
	wpa_auth_sta_deinit(r.auth);
	wpa_deinit(r.group);
	wpa_sm_deinit(r.supp);
	eloop_destroy();
	return 0;
}

int main(void)
{
	int rc;

	if (getenv("V"))
		wpa_debug_level = MSG_DEBUG;
	else
		wpa_debug_level = MSG_ERROR;
	if (os_program_init())
		return 9;
	rc = run("psk", 0, WPA_KEY_MGMT_PSK);
	rc = rc ? rc : run("psk-protected-management", 1, WPA_KEY_MGMT_PSK);
	rc = rc ? rc : run("psk-sha256-protected-management", 2, WPA_KEY_MGMT_PSK_SHA256);
	os_program_deinit();
	return rc;
}
