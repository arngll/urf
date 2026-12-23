/* SPDX-License-Identifier: ISC */

#include <stdio.h>

extern int daemon_start(int ignore_children);

int main(void)
{
	printf("written before daemon_start\n");
	daemon_start(0);
	return 0;
}
