/* SPDX-License-Identifier: ISC */

#include <netax25/daemon.h>
#include <stdio.h>

int main(void)
{
	printf("written before daemon_start\n");
	daemon_start(0);
	return 0;
}
