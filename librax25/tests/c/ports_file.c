/* SPDX-License-Identifier: ISC */

#include <stdio.h>

const char *ax25_config_ports_file(void);

int main(void)
{
	puts(ax25_config_ports_file());
	return 0;
}
