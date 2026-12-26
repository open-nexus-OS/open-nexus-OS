<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: BSD-3-Clause -->

# The radio's tables (TASK-0249 P2, ADR-0116)

Numbers for the WiFi chip's radio: what its registers get at the start and during a calibration, and
the transmit limits of each country. They come out of the openly licensed driver of the chip's
family, taken under its BSD-3-Clause option (`LICENSE` beside them), read by
`tools/gen-wlan-tables.py`: that file says how each is laid out. Nothing in them was changed.
`scripts/check-firmware-provenance.sh` (in `just check`) holds them to the hashes named here.

Source: `drivers/net/wireless/realtek/rtw89/` at commit
`ec8fa15f156edcd80643ae3ea2b1ffac847b71ec`. To make them again:

```bash
tools/gen-wlan-tables.py <directory with the sources> <commit> source/drivers/net/wifid/chip/tables
```

| Source | sha256 |
|---|---|
| `rtw8852b_table.c` | `bcee2f4357f6ada16c831f460edc5e00c5471a79333b606e36cfa0b630352d09` |
| `rtw8852b_rfk_table.c` | `ebc6840d2e15c7a9f12fb7d7121ca19bb8acff93524d3902a7ce892e0714fc21` |
| `regd.c` | `4c24c2e92246693ed766fc9feed291caf1b6e4e3ffad26749b9418299746ae21` |
| `rtw8852b_rfk.c` | `e8c589ad59c0877e21c90a7d59554af2f975ef8c29f7ad22538b73bc14aa1fa3` |
| `rtw8852b_common.c` | `88237c313fa97fc2556826b2499e42e939cab87df5dd740428d0b18c15377bc9` |

| File | Bytes | sha256 |
|---|---|---|
| `baseband.bin` | 8104 | `50edfc59382a5ecaecd758dac8d51e16ed3e6e664923c683f5109d273eebe2ae` |
| `calibration.bin` | 10560 | `2fc8d97a1198e0d99e1c3c9486f560cf7d2610481794686f0d267244a5680061` |
| `domains.bin` | 968 | `b11f1f7542c0f8ba8706fc06be2a839008127e309ae5a658d6883fbf14e5d666` |
| `gain.bin` | 528 | `7cbb91ef9a35ba4b66ad9fa43f9154ca99a0a67bcc95ad90d0849cbc7ad15b66` |
| `limit_2g.bin` | 6384 | `6fb4789f49609d14be21673e942c903cc8b98db46411fa2c2be5f2a429d23bbd` |
| `limit_5g.bin` | 36252 | `05cd02eafbf8ddb5be4db7f70a373e952ac2965404097db9707324e02d6fdaf4` |
| `limit_ru_2g.bin` | 1596 | `e05e4501ef4091be01ebc33a5521e490582e7d3d71f82ae892c5e0f416dcec75` |
| `limit_ru_5g.bin` | 6042 | `5357c106174f3cf0303216d390a857b1d0978fce9741722c155d8f57b78ef559` |
| `radio_a.bin` | 66360 | `ece1695d837118be20889eef898deb2318cf6c0bf51a9aaadca4db72e7655f9b` |
| `radio_b.bin` | 67136 | `4adc3b417009a59fe4b44f5b1d6e8db4bc83b034a7f671422f7b5fe52f0c8429` |
| `rate_power.bin` | 288 | `4341a507da744950746ab8c47e249fd6c681afb8a32c417baeb6afe092fce082` |
| `shape.bin` | 114 | `1a9e58590555898cdacf7e14ea804932c9e0fdc379684839c0cdb0c3b26fa0ff` |
| `steps.bin` | 13000 | `f37a9ae5708d1b56a2e0a6b09a296385bd98f14b1599a73a704b78cc46b98569` |
| `swing.bin` | 600 | `7626074cac8eae43086c95fd65f53da8c23e64ba50d59a40e47997ac78b9e547` |
