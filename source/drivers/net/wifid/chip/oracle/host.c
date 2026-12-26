/* SPDX-License-Identifier: BSD-3-Clause */
/* Copyright 2026 Open Nexus OS Contributors */
/* The functions of a kernel the reference calls on its way through a trace, on a C library. */
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

unsigned long long oracle_seed;
static char **args;
static int arg_count;
void oracle_run(void);

void oracle_put(const char *text)
{
	fputs(text, stdout);
}

int oracle_format(char *out, unsigned long len, const char *format, ...)
{
	va_list list;
	int n;

	va_start(list, format);
	n = vsnprintf(out, len, format, list);
	va_end(list);
	return n;
}

long oracle_arg(int i, long otherwise)
{
	return i < arg_count ? strtol(args[i], 0, 0) : otherwise;
}

/* A function of the kernel that does nothing here: said once. */
void oracle_stub(const char *name)
{
	static const char *seen[400];
	static int count;
	int i;

	for (i = 0; i < count; i++)
		if (seen[i] == name)
			return;
	if (count < 400)
		seen[count++] = name;
	fprintf(stderr, "stub %s\n", name);
}

int main(int count, char **values)
{
	setvbuf(stdout, 0, _IOFBF, 1 << 20);
	oracle_seed = count > 1 ? strtoull(values[1], 0, 0) : 0;
	args = values + 2;
	arg_count = count - 2;
	oracle_run();
	fflush(stdout);
	return 0;
}

/* Memory. */
void *oracle_zalloc(unsigned long len)
{
	return calloc(1, len + 64);
}

void *alloc_workqueue(void)
{
	return calloc(1, 4096);
}

void *__kmalloc_noprof(unsigned long len, unsigned int flags)
{
	return oracle_zalloc(len);
}

void *__kmalloc_cache_noprof(void *cache, unsigned int flags, unsigned long len)
{
	return oracle_zalloc(len);
}

void *vmalloc_noprof(unsigned long len)
{
	return oracle_zalloc(len);
}

void *devm_kmemdup(void *dev, const void *from, unsigned long len, unsigned int flags)
{
	return memcpy(oracle_zalloc(len), from, len);
}

/* What the reference says. */
#define SAYS(name, how) \
	void name(void *dev, const char *format, ...) \
	{ \
		va_list list; \
		va_start(list, format); \
		fputs(how ": ", stderr); \
		vfprintf(stderr, format, list); \
		va_end(list); \
	}
SAYS(_dev_err, "error")
SAYS(_dev_warn, "warning")
SAYS(_dev_info, "info")

void __warn_printk(const char *format, ...)
{
	fprintf(stderr, "WARN: %s", format);
}

int scnprintf(char *out, unsigned long len, const char *format, ...)
{
	va_list list;
	int n;

	va_start(list, format);
	n = vsnprintf(out, len, format, list);
	va_end(list);
	return n < (int)len ? n : (int)len - 1;
}

/* Time. */
unsigned long __msecs_to_jiffies(unsigned int ms)
{
	return ms;
}

unsigned long __usecs_to_jiffies(unsigned int us)
{
	return us / 1000;
}

/* Bits and lists. */
unsigned int __sw_hweight32(unsigned int x)
{
	return __builtin_popcount(x);
}

unsigned long __sw_hweight64(unsigned long x)
{
	return __builtin_popcountl(x);
}

static unsigned long find(const unsigned long *map, unsigned long len, unsigned long i, int bit)
{
	while (i < len && (map[i / 64] >> i % 64 & 1) != bit)
		i++;
	return i;
}

unsigned long _find_first_zero_bit(const unsigned long *map, unsigned long len)
{
	return find(map, len, 0, 0);
}

unsigned long _find_next_zero_bit(const unsigned long *map, unsigned long len, unsigned long from)
{
	return find(map, len, from, 0);
}

unsigned long _find_first_bit(const unsigned long *map, unsigned long len)
{
	return find(map, len, 0, 1);
}

unsigned long _find_next_bit(const unsigned long *map, unsigned long len, unsigned long from)
{
	return find(map, len, from, 1);
}

unsigned char __list_add_valid_or_report(void)
{
	return 1;
}

unsigned char __list_del_entry_valid_or_report(void)
{
	return 1;
}

unsigned int ieee80211_channel_to_freq_khz(int channel, int band)
{
	if (channel <= 0 || band > 1)
		return 0;
	if (band == 1)
		return (5000 + channel * 5) * 1000;
	return channel == 14 ? 2484000 : channel < 14 ? (2407 + channel * 5) * 1000 : 0;
}
