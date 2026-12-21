/* SPDX-License-Identifier: ISC */

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <unistd.h>
#include <netax25/ax25.h>
#include <netrose/rose.h>
#include <netax25/procutils.h>

#include "programs.h"

static void file(const char *path)
{
	char line[512];
	FILE *stream = fopen(path, "r");

	if (stream == NULL) {
		perror(path);
		exit(1);
	}
	while (fgets(line, sizeof line, stream) != NULL)
		printf("%s: %s", path, line);
	fclose(stream);
}

static void sockets(void)
{
	struct proc_rs *list = read_proc_rs();

	for (struct proc_rs *rp = list; rp != NULL; rp = rp->next) {
		printf("read_proc_rs dest_addr=%s dest_call=%s src_addr=%s src_call=%s dev=%s",
		    rp->dest_addr, rp->dest_call, rp->src_addr, rp->src_call, rp->dev);
		printf(" lci=%03X neigh=%u st=%u vs=%u vr=%u va=%u t=%u t1=%u t2=%u t3=%u hb=%u",
		    rp->lci, rp->neigh, rp->st, rp->vs, rp->vr, rp->va, rp->t, rp->t1, rp->t2, rp->t3,
		    rp->hb);
		printf(" sndq=%lu rcvq=%lu\n", rp->sndq, rp->rcvq);
	}
	free_proc_rs(list);
}

static void neighbors(void)
{
	struct proc_rs_neigh *list = read_proc_rs_neigh();

	for (struct proc_rs_neigh *np = list; np != NULL; np = np->next)
		printf("read_proc_rs_neigh addr=%d call=%s dev=%s count=%u use=%u mode=%s restart=%s "
		       "t0=%u tf=%u\n",
		    np->addr, np->call, np->dev, np->count, np->use, np->mode, np->restart, np->t0,
		    np->tf);
	free_proc_rs_neigh(list);
}

static void nodes(void)
{
	struct proc_rs_nodes *list = read_proc_rs_nodes();

	for (struct proc_rs_nodes *np = list; np != NULL; np = np->next)
		printf("read_proc_rs_nodes address=%s mask=%u n=%u neigh1=%u neigh2=%u neigh3=%u\n",
		    np->address, np->mask, np->n, np->neigh1, np->neigh2, np->neigh3);
	free_proc_rs_nodes(list);
}

static void routes(void)
{
	struct proc_rs_route *list = read_proc_rs_routes();

	if (list == NULL)
		printf("read_proc_rs_routes=(null)\n");
	for (struct proc_rs_route *rp = list; rp != NULL; rp = rp->next)
		printf("read_proc_rs_routes lci1=%03X address1=%s call1=%s neigh1=%u lci2=%03X "
		       "address2=%s call2=%s neigh2=%u\n",
		    rp->lci1, rp->address1, rp->call1, rp->neigh1, rp->lci2, rp->address2, rp->call2,
		    rp->neigh2);
	free_proc_rs_routes(list);
}

int main(void)
{
	struct sockaddr_rose local = {
		.srose_family = AF_ROSE,
		.srose_addr = { { 0x31, 0x00, 0x12, 0x34, 0x56 } },
	};
	struct sockaddr_rose remote = {
		.srose_family = AF_ROSE,
		.srose_addr = { { 0x31, 0x00, 0x76, 0x54, 0x32 } },
	};
	struct stat status;
	int fd = checked("socket", socket(AF_ROSE, SOCK_SEQPACKET, 0));

	encode(&local.srose_call, "KZ2X", 7);
	encode(&remote.srose_call, "KZ2Y", 9);
	checked("bind", bind(fd, (const struct sockaddr *)&local, sizeof local));
	checked("connect", connect(fd, (const struct sockaddr *)&remote, sizeof remote));
	checked("fstat", fstat(fd, &status));
	printf("inode=%lu\n", (unsigned long)status.st_ino);
	file("/proc/net/rose");
	sockets();
	file("/proc/net/rose_neigh");
	neighbors();
	file("/proc/net/rose_nodes");
	nodes();
	file("/proc/net/rose_routes");
	routes();
	checked("close", close(fd));
	return 0;
}
