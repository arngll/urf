/* SPDX-License-Identifier: ISC */

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <unistd.h>
#include <netax25/ax25.h>
#include <netax25/nrconfig.h>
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
	struct proc_nr *list = read_proc_nr();

	for (struct proc_nr *np = list; np != NULL; np = np->next) {
		printf("read_proc_nr user_addr=%s dest_node=%s src_node=%s dev=%s", np->user_addr,
		    np->dest_node, np->src_node, np->dev);
		printf(" my_circuit=%s ur_circuit=%s st=%u vs=%u vr=%u va=%u", np->my_circuit,
		    np->ur_circuit, np->st, np->vs, np->vr, np->va);
		printf(" t1timer=%lu t1=%lu t2timer=%lu t2=%lu t4timer=%lu t4=%lu", np->t1timer, np->t1,
		    np->t2timer, np->t2, np->t4timer, np->t4);
		printf(" idletimer=%lu idle=%lu n2count=%u n2=%u window=%u sndq=%u rcvq=%u inode=%lu\n",
		    np->idletimer, np->idle, np->n2count, np->n2, np->window, np->sndq, np->rcvq,
		    np->inode);
	}
	free_proc_nr(list);
}

static void neighbor(const char *label, const struct proc_nr_neigh *np)
{
	if (np == NULL)
		printf("%s=(null)\n", label);
	else
		printf("%s addr=%d call=%s dev=%s qual=%d lock=%d cnt=%d\n", label, np->addr, np->call,
		    np->dev, np->qual, np->lock, np->cnt);
}

static void node(const char *label, const struct proc_nr_nodes *np)
{
	if (np == NULL) {
		printf("%s=(null)\n", label);
		return;
	}
	printf("%s call=%s alias=%s w=%u n=%u", label, np->call, np->alias, np->w, np->n);
	printf(" qual1=%u obs1=%u addr1=%d", np->qual1, np->obs1, np->addr1);
	printf(" qual2=%u obs2=%u addr2=%d", np->qual2, np->obs2, np->addr2);
	printf(" qual3=%u obs3=%u addr3=%d\n", np->qual3, np->obs3, np->addr3);
}

int main(void)
{
	struct full_sockaddr_ax25 local = { .fsa_ax25 = { .sax25_family = AF_NETROM } };
	struct full_sockaddr_ax25 remote = { .fsa_ax25 = { .sax25_family = AF_NETROM } };
	struct proc_nr_neigh *neighbors;
	struct proc_nr_nodes *nodes;
	struct stat status;
	int fd;

	printf("nr_config_load_ports=%d\n", nr_config_load_ports());
	encode(&local.fsa_ax25.sax25_call, "KZ2X", 2);
	encode(&remote.fsa_ax25.sax25_call, "KZ2Y", 0);
	fd = checked("socket", socket(AF_NETROM, SOCK_SEQPACKET, 0));
	checked("bind", bind(fd, (const struct sockaddr *)&local, sizeof local));
	checked("connect", connect(fd, (const struct sockaddr *)&remote, sizeof remote));

	checked("fstat", fstat(fd, &status));
	printf("inode=%lu\n", (unsigned long)status.st_ino);
	file("/proc/net/nr");
	sockets();
	file("/proc/net/nr_neigh");
	neighbors = read_proc_nr_neigh();
	for (struct proc_nr_neigh *np = neighbors; np != NULL; np = np->next)
		neighbor("read_proc_nr_neigh", np);
	free_proc_nr_neigh(neighbors);
	file("/proc/net/nr_nodes");
	nodes = read_proc_nr_nodes();
	for (struct proc_nr_nodes *np = nodes; np != NULL; np = np->next)
		node("read_proc_nr_nodes", np);
	free_proc_nr_nodes(nodes);
	neighbor("find_neigh(2)", find_neigh(2, NULL));
	neighbor("find_neigh(3)", find_neigh(3, NULL));
	node("find_node(KZ2Y-0)", find_node("KZ2Y-0", NULL));
	node("find_node(KZZNOD)", find_node("KZZNOD", NULL));
	node("find_node(KZ2W-0)", find_node("KZ2W-0", NULL));
	checked("close", close(fd));
	return 0;
}
