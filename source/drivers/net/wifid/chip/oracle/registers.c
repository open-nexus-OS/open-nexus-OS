/* SPDX-License-Identifier: BSD-3-Clause */
/* Copyright 2026 Open Nexus OS Contributors */
/*
 * What the chip answers where a routine waits or reads back, as little as can be. The same rules
 * are in the Rust model (source/drivers/net/wifid/chip/src/model/radio.rs): both see one chip.
 */
typedef unsigned int u32;
typedef unsigned char u8;

extern unsigned long long oracle_seed;

/* What is behind an address nobody wrote yet. */
u32 oracle_unknown(unsigned long long x)
{
	x += 0x9e3779b97f4a7c15ull * (oracle_seed + 1);
	x = (x ^ x >> 30) * 0xbf58476d1ce4e5b9ull;
	x = (x ^ x >> 27) * 0x94d049bb133111ebull;
	return x ^ x >> 31;
}

/* The factory's store: blocks 0x42 to 0x5f of its map, and the trims. */
static u8 store[2048];

void oracle_fill_store(int front_end)
{
	u32 at = 4, block, i;

	for (i = 0; i < 2048; i++)
		store[i] = 0xff;
	for (block = 0x42; block < 0x60; block++) {
		store[at++] = 0x30 | block >> 4;
		store[at++] = (block & 15) << 4;
		for (i = block * 8; i < block * 8 + 8; i++)
			store[at++] = i == 0x2ca ? front_end : oracle_unknown(0x42000 + i);
	}
	for (i = 0; i < 128; i++)
		store[0x580 + i] = oracle_unknown(0x43000 + i);
}

/* The analogue part's registers of both paths. */
static u32 analogue[2][256], analogue_mask = 0xfffff, analogue_asked;
static u8 analogue_known[2][256];

static u32 *analogue_word(u32 path, u32 reg)
{
	path &= 1;
	reg &= 255;
	if (!analogue_known[path][reg]) {
		analogue_known[path][reg] = 1;
		analogue[path][reg] = oracle_unknown(0x40000 + (path << 8) + reg) & 0xfffff;
	}
	return &analogue[path][reg];
}

/* The crystal's bytes. */
static u8 crystal[256], crystal_known[256];
static u32 crystal_asked;

static u8 crystal_byte(u32 reg)
{
	reg &= 255;
	return crystal_known[reg] ? crystal[reg] : oracle_unknown(0x41000 + reg);
}

/* Takes note of a register's new value. */
void oracle_wrote(u32 reg, u32 value)
{
	if (reg == 0x10374)
		analogue_mask = value & 0xfffff;
	if (reg == 0x10370) {
		u32 *word = analogue_word(value >> 28 & 7, value >> 20 & 255);
		u32 mask = value >> 31 ? analogue_mask : 0xfffff;

		*word = (*word & ~mask) | (value & mask);
	}
	if (reg == 0x10378)
		analogue_asked = value & 0x7ff;
	if (reg == 0x270) {
		crystal_asked = value;
		if ((value >> 24 & 3) == 0) {
			u32 which = value & 255, mask = value >> 16 & 255;

			crystal[which] = (crystal_byte(which) & ~mask) | (value >> 8 & mask);
			crystal_known[which] = 1;
		}
	}
}

/* What a register reads that does not keep what was written to it; 0 = it does. */
int oracle_answers(u32 reg, u32 stored, int written, u32 *out)
{
	u32 at;

	switch (reg) {
	case 0x270:
		at = crystal_asked >> 24 & 3 ? crystal_byte(crystal_asked) : crystal_asked >> 8 & 255;
		*out = (crystal_asked & ~0x8000ff00u) | at << 8;
		return 1;
	case 0x30:
		*out = (stored & 0xffff0000u) | 1u << 29 | store[stored >> 16 & 0x7ff];
		return 1;
	/* The other radio's registers, the firmware's mailbox. */
	case 0xdaf0:
		*out = stored | 1u << 29;
		return 1;
	case 0x8150:
		*out = (stored & ~0x7fu) | 4;
		return 1;
	case 0x8160:
		*out = stored & ~0xffu;
		return 1;
	case 0x8164:
		*out = (stored & ~0xffu) | 1;
		return 1;
	/* Both halves of the MAC run, the store was loaded: asked by the reference alone. */
	case 0xc000:
		*out = stored | 1u << 30;
		return 1;
	case 0x8400:
		*out = stored | 3u << 29;
		return 1;
	case 0x8:
		*out = stored | 1u << 21;
		return 1;
	/* A port that was never used. */
	case 0xc400:
		*out = stored & ~4u;
		return !written;
	/* A register of the analogue part, never busy. */
	case 0x1174c:
		at = analogue_asked & 255;
		*out = *analogue_word(analogue_asked >> 8, at);
		if (at == 0x1c)
			*out |= 1 << 3;
		if (at == 0xb7)
			*out &= ~(1u << 8);
		if (at == 0 && *out >> 16 == 2)
			*out |= 1 << 16;
		*out |= 1 << 26;
		return 1;
	/* Parts of the calibration that say when they are done. */
	case 0x1c040:
	case 0x1c064:
	case 0x1c140:
	case 0x1c164:
		*out = stored | 1u << 31;
		return 1;
	case 0x1c05c:
	case 0x1c080:
	case 0x1c15c:
	case 0x1c180:
		*out = stored | 1 << 2;
		return 1;
	case 0x1c0d0:
		*out = stored | 1 << 3;
		return 1;
	case 0x1c0fc:
	case 0x1c1fc:
		*out = stored | 1;
		return 1;
	case 0x1bff8:
		*out = (stored & ~0xffu) | 0x55;
		return 1;
	case 0x180fc:
		*out = (stored & ~0xffffu) | 0x8000;
		return 1;
	case 0x18080:
		*out = (stored & ~0xffu) | 4;
		return 1;
	}
	return 0;
}
