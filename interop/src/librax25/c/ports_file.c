/* SPDX-License-Identifier: ISC */

#include <netax25/ax25.h>
#include <netax25/axconfig.h>
#include <stdio.h>

int main(void)
{
	puts(ax25_config_ports_file());
	return 0;
}
