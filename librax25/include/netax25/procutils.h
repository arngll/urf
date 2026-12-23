/* SPDX-License-Identifier: ISC */

/*
 * cbindgen generated this file from librax25's Rust source.  To regenerate
 * it, run this in the directory librax25:
 *
 *	cbindgen --config cbindgen/procutils.toml --output include/netax25/procutils.h cbindgen/procutils.rs
 */

#ifndef RAX25_NETAX25_PROCUTILS_H
#define RAX25_NETAX25_PROCUTILS_H

#if !defined(TRUE)
#define TRUE 1
#endif

#if !defined(FALSE)
#define FALSE 0
#endif

struct proc_ax25 {
        unsigned long magic;
        char dev[14];
        char src_addr[10];
        char dest_addr[10];
        char digi_addr[8][11];
        int ndigi;
        unsigned char st;
        unsigned short vs;
        unsigned short vr;
        unsigned short va;
        unsigned long t1timer;
        unsigned long t1;
        unsigned long t2timer;
        unsigned long t2;
        unsigned long t3timer;
        unsigned long t3;
        unsigned long idletimer;
        unsigned long idle;
        unsigned char n2count;
        unsigned char n2;
        unsigned long rtt;
        unsigned char window;
        unsigned short paclen;
        unsigned short sndq;
        unsigned short rcvq;
        unsigned long inode;
        struct proc_ax25 *next;
};

struct proc_ax25_route {
        char call[10];
        char dev[14];
        int cnt;
        long t;
        struct proc_ax25_route *next;
};

struct proc_nr {
        char user_addr[10];
        char dest_node[10];
        char src_node[10];
        char dev[14];
        char my_circuit[6];
        char ur_circuit[6];
        unsigned char st;
        unsigned short vs;
        unsigned short vr;
        unsigned short va;
        unsigned long t1timer;
        unsigned long t1;
        unsigned long t2timer;
        unsigned long t2;
        unsigned long t4timer;
        unsigned long t4;
        unsigned long idletimer;
        unsigned long idle;
        unsigned char n2count;
        unsigned char n2;
        unsigned char window;
        unsigned short sndq;
        unsigned short rcvq;
        unsigned long inode;
        struct proc_nr *next;
};

struct proc_nr_neigh {
        int addr;
        char call[10];
        char dev[14];
        int qual;
        int lock;
        int cnt;
        struct proc_nr_neigh *next;
};

struct proc_nr_nodes {
        char call[10];
        char alias[7];
        unsigned char w;
        unsigned char n;
        unsigned char qual1;
        unsigned char qual2;
        unsigned char qual3;
        unsigned char obs1;
        unsigned char obs2;
        unsigned char obs3;
        int addr1;
        int addr2;
        int addr3;
        struct proc_nr_nodes *next;
};

struct proc_rs {
        char dest_addr[11];
        char dest_call[10];
        char src_addr[11];
        char src_call[10];
        char dev[14];
        unsigned short lci;
        unsigned int neigh;
        unsigned char st;
        unsigned short vs;
        unsigned short vr;
        unsigned short va;
        unsigned short t;
        unsigned short t1;
        unsigned short t2;
        unsigned short t3;
        unsigned short hb;
        unsigned long sndq;
        unsigned long rcvq;
        struct proc_rs *next;
};

struct proc_rs_neigh {
        int addr;
        char call[10];
        char dev[14];
        unsigned int count;
        unsigned int use;
        char mode[4];
        char restart[4];
        unsigned short t0;
        unsigned short tf;
        struct proc_rs_neigh *next;
};

struct proc_rs_nodes {
        char address[11];
        unsigned char mask;
        unsigned char n;
        unsigned int neigh1;
        unsigned int neigh2;
        unsigned int neigh3;
        struct proc_rs_nodes *next;
};

struct proc_rs_route {
        unsigned short lci1;
        char address1[11];
        char call1[10];
        unsigned int neigh1;
        unsigned short lci2;
        char address2[11];
        char call2[10];
        unsigned int neigh2;
        struct proc_rs_route *next;
};

#ifdef __cplusplus
extern "C" {
#endif // __cplusplus

struct proc_ax25 *read_proc_ax25(void);

void free_proc_ax25(struct proc_ax25 *list);

struct proc_ax25_route *read_proc_ax25_route(void);

void free_proc_ax25_route(struct proc_ax25_route *list);

struct proc_nr *read_proc_nr(void);

void free_proc_nr(struct proc_nr *list);

struct proc_nr_neigh *read_proc_nr_neigh(void);

void free_proc_nr_neigh(struct proc_nr_neigh *list);

struct proc_nr_nodes *read_proc_nr_nodes(void);

void free_proc_nr_nodes(struct proc_nr_nodes *list);

struct proc_rs *read_proc_rs(void);

void free_proc_rs(struct proc_rs *list);

struct proc_rs_neigh *read_proc_rs_neigh(void);

void free_proc_rs_neigh(struct proc_rs_neigh *list);

struct proc_rs_nodes *read_proc_rs_nodes(void);

void free_proc_rs_nodes(struct proc_rs_nodes *list);

struct proc_rs_route *read_proc_rs_routes(void);

void free_proc_rs_routes(struct proc_rs_route *list);

char *get_call(int user);

struct proc_ax25 *find_link(const char *source, const char *destination, const char *device);

struct proc_nr_neigh *find_neigh(int addr, struct proc_nr_neigh *list);

struct proc_nr_nodes *find_node(const char *name, struct proc_nr_nodes *list);

#ifdef __cplusplus
}  // extern "C"
#endif  // __cplusplus

#endif  /* RAX25_NETAX25_PROCUTILS_H */
