/* SPDX-License-Identifier: ISC */

#include <stdlib.h>

#include "programs.h"
#include "tables.h"

static void ax25_link(const struct proc_ax25 *link)
{
	printf("magic %lx dev %s src %s dest %s", link->magic, link->dev, link->src_addr,
	    link->dest_addr);
	for (int i = 0; i < link->ndigi; i++)
		printf(" via %s", link->digi_addr[i]);
	printf(" st %u vs %u vr %u va %u", link->st, link->vs, link->vr, link->va);
	printf(" t1 %lu/%lu t2 %lu/%lu t3 %lu/%lu idle %lu/%lu n2 %u/%u", link->t1timer, link->t1,
	    link->t2timer, link->t2, link->t3timer, link->t3, link->idletimer, link->idle,
	    link->n2count, link->n2);
	printf(" rtt %lu window %u paclen %u sndq %u rcvq %u inode %lu\n", link->rtt, link->window,
	    link->paclen, link->sndq, link->rcvq, link->inode);
}

static void ax25_route(const struct proc_ax25_route *route)
{
	printf("call %s dev %s cnt %d t %ld\n", route->call, route->dev, route->cnt, route->t);
}

static void netrom_socket(const struct proc_nr *socket)
{
	printf("user %s dest %s src %s dev %s my %s ur %s", socket->user_addr, socket->dest_node,
	    socket->src_node, socket->dev, socket->my_circuit, socket->ur_circuit);
	printf(" st %u vs %u vr %u va %u", socket->st, socket->vs, socket->vr, socket->va);
	printf(" t1 %lu/%lu t2 %lu/%lu t4 %lu/%lu idle %lu/%lu n2 %u/%u", socket->t1timer,
	    socket->t1, socket->t2timer, socket->t2, socket->t4timer, socket->t4,
	    socket->idletimer, socket->idle, socket->n2count, socket->n2);
	printf(" window %u sndq %u rcvq %u inode %lu\n", socket->window, socket->sndq,
	    socket->rcvq, socket->inode);
}

static void netrom_neighbor(const struct proc_nr_neigh *neighbor)
{
	printf("addr %d call %s dev %s qual %d lock %d cnt %d\n", neighbor->addr, neighbor->call,
	    neighbor->dev, neighbor->qual, neighbor->lock, neighbor->cnt);
}

static void netrom_node(const struct proc_nr_nodes *node)
{
	printf("call %s alias %s w %u n %u", node->call, node->alias, node->w, node->n);
	printf(" | qual %u obs %u addr %d", node->qual1, node->obs1, node->addr1);
	printf(" | qual %u obs %u addr %d", node->qual2, node->obs2, node->addr2);
	printf(" | qual %u obs %u addr %d\n", node->qual3, node->obs3, node->addr3);
}

static void rose_socket(const struct proc_rs *socket)
{
	printf("dest %s %s src %s %s dev %s lci %03X neigh %u", socket->dest_addr,
	    socket->dest_call, socket->src_addr, socket->src_call, socket->dev, socket->lci,
	    socket->neigh);
	printf(" st %u vs %u vr %u va %u t %u t1 %u t2 %u t3 %u hb %u sndq %lu rcvq %lu\n",
	    socket->st, socket->vs, socket->vr, socket->va, socket->t, socket->t1, socket->t2,
	    socket->t3, socket->hb, socket->sndq, socket->rcvq);
}

static void rose_neighbor(const struct proc_rs_neigh *neighbor)
{
	printf("addr %d call %s dev %s count %u use %u mode %s restart %s t0 %u tf %u\n",
	    neighbor->addr, neighbor->call, neighbor->dev, neighbor->count, neighbor->use,
	    neighbor->mode, neighbor->restart, neighbor->t0, neighbor->tf);
}

static void rose_node(const struct proc_rs_nodes *node)
{
	printf("address %s mask %u n %u neigh %u %u %u\n", node->address, node->mask, node->n,
	    node->neigh1, node->neigh2, node->neigh3);
}

static void rose_route(const struct proc_rs_route *route)
{
	printf("%03X %s %s %u to %03X %s %s %u\n", route->lci1, route->address1, route->call1,
	    route->neigh1, route->lci2, route->address2, route->call2, route->neigh2);
}

static void called(int uid)
{
	const char *call;

	errno = EDOM;
	call = get_call(uid);
	printf("get_call(%d) = %s %s\n", uid, call == NULL ? "NULL" : call,
	    strerrorname_np(errno));
}

#define FOUND(entry, call, expression) \
	do { \
		errno = EDOM; \
		__auto_type found_ = (expression); \
		int error_ = errno; \
		printf("%s", call); \
		if (found_ == NULL) \
			printf(" = NULL %s\n", strerrorname_np(error_)); \
		else { \
			printf(" next %d ", found_->next != NULL); \
			entry(found_); \
		} \
	} while (0)

static void in_a_list(void)
{
	struct proc_nr_neigh *neighbors = read_proc_nr_neigh();
	struct proc_nr_nodes *nodes = read_proc_nr_nodes();

	printf("find_neigh is the list's own entry: %d\n", find_neigh(10, neighbors) == neighbors);
	printf("find_node is the list's own entry: %d\n", find_node("KZNODE", nodes) == nodes);
	FOUND(netrom_neighbor, "find_neigh(9, list)", find_neigh(9, neighbors));
	FOUND(netrom_node, "find_node(ZZ, list)", find_node("ZZ", nodes));
	free_proc_nr_neigh(neighbors);
	free_proc_nr_nodes(nodes);
}

int main(void)
{
	TABLE(proc_ax25, ax25_link, read_proc_ax25, free_proc_ax25);
	FOUND(ax25_link, "find_link(KZ2X-1, KZ2Y-0, ax0)", find_link("KZ2X-1", "KZ2Y-0", "ax0"));
	FOUND(ax25_link, "find_link(KZ2X-1, KZ2Y-0, ax1)", find_link("KZ2X-1", "KZ2Y-0", "ax1"));
	TABLE(proc_ax25_route, ax25_route, read_proc_ax25_route, free_proc_ax25_route);
	called(1000);
	called(1001);
	TABLE(proc_nr, netrom_socket, read_proc_nr, free_proc_nr);
	TABLE(proc_nr_neigh, netrom_neighbor, read_proc_nr_neigh, free_proc_nr_neigh);
	TABLE(proc_nr_nodes, netrom_node, read_proc_nr_nodes, free_proc_nr_nodes);
	printf("nr_config_load_ports = %d\n", nr_config_load_ports());
	TABLE(proc_nr_nodes, netrom_node, read_proc_nr_nodes, free_proc_nr_nodes);
	in_a_list();
	FOUND(netrom_neighbor, "find_neigh(10, NULL)", find_neigh(10, NULL));
	FOUND(netrom_node, "find_node(KZ2Y-0, NULL)", find_node("KZ2Y-0", NULL));
	FOUND(netrom_node, "find_node(kzynod, NULL)", find_node("kzynod", NULL));
	TABLE(proc_rs, rose_socket, read_proc_rs, free_proc_rs);
	TABLE(proc_rs_neigh, rose_neighbor, read_proc_rs_neigh, free_proc_rs_neigh);
	TABLE(proc_rs_nodes, rose_node, read_proc_rs_nodes, free_proc_rs_nodes);
	TABLE(proc_rs_route, rose_route, read_proc_rs_routes, free_proc_rs_routes);
	TABLE(proc_rs_route, rose_route, read_proc_rs_routes, free_proc_rs_routes);
	return 0;
}
