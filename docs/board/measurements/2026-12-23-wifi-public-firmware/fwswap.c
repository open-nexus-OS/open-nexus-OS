// SPDX-License-Identifier: (MIT OR GPL-2.0)
// Measurement instrument: puts another firmware image into the driver module's own array.
#include <linux/module.h>
#include <linux/kernel_read_file.h>
#include <linux/vmalloc.h>
static char *image; module_param(image, charp, 0400);
static ulong arr, alen; module_param(arr, ulong, 0400); module_param(alen, ulong, 0400);
static uint had; module_param(had, uint, 0400);
static uint room; module_param(room, uint, 0400);
static int __init in(void)
{
	void *buf = NULL; ssize_t n = kernel_read_file_from_path(image, 0, &buf, 1 << 20, NULL, READING_FIRMWARE); int e = 0;
	if (n < 0) return n;
	if (!arr || !alen || *(u32 *)alen != had || *(u8 *)arr != 0x02 || n > room) e = -EINVAL;
	else { memcpy((void *)arr, buf, n); *(u32 *)alen = n; }
	vfree(buf); return e;
}
static void __exit out(void) { }
module_init(in); module_exit(out); MODULE_LICENSE("Dual MIT/GPL");
