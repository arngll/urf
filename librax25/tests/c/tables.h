/* SPDX-License-Identifier: ISC */

struct ax25_route {
	char call[10];
	char dev[14];
	int cnt;
	long t;
	struct ax25_route *next;
};

struct ax25_link {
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
	struct ax25_link *next;
};

struct netrom_socket {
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
	struct netrom_socket *next;
};

struct netrom_neighbor {
	int addr;
	char call[10];
	char dev[14];
	int qual;
	int lock;
	int cnt;
	struct netrom_neighbor *next;
};

struct netrom_node {
	char call[10];
	char alias[7];
	unsigned char w;
	unsigned char n;
	unsigned char qual[3];
	unsigned char obs[3];
	int addr[3];
	struct netrom_node *next;
};

struct rose_socket {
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
	struct rose_socket *next;
};

struct rose_neighbor {
	int addr;
	char call[10];
	char dev[14];
	unsigned int count;
	unsigned int use;
	char mode[4];
	char restart[4];
	unsigned short t0;
	unsigned short tf;
	struct rose_neighbor *next;
};

struct rose_node {
	char address[11];
	unsigned char mask;
	unsigned char n;
	unsigned int neigh[3];
	struct rose_node *next;
};

struct rose_route {
	unsigned short lci1;
	char address1[11];
	char call1[10];
	unsigned int neigh1;
	unsigned short lci2;
	char address2[11];
	char call2[10];
	unsigned int neigh2;
	struct rose_route *next;
};

struct ax25_link *read_proc_ax25(void);
void free_proc_ax25(struct ax25_link *list);
struct ax25_route *read_proc_ax25_route(void);
void free_proc_ax25_route(struct ax25_route *list);
struct netrom_socket *read_proc_nr(void);
void free_proc_nr(struct netrom_socket *list);
struct netrom_neighbor *read_proc_nr_neigh(void);
void free_proc_nr_neigh(struct netrom_neighbor *list);
struct netrom_node *read_proc_nr_nodes(void);
void free_proc_nr_nodes(struct netrom_node *list);
struct rose_socket *read_proc_rs(void);
void free_proc_rs(struct rose_socket *list);
struct rose_neighbor *read_proc_rs_neigh(void);
void free_proc_rs_neigh(struct rose_neighbor *list);
struct rose_node *read_proc_rs_nodes(void);
void free_proc_rs_nodes(struct rose_node *list);
struct rose_route *read_proc_rs_routes(void);
void free_proc_rs_routes(struct rose_route *list);
char *get_call(int uid);
struct ax25_link *find_link(const char *source, const char *destination, const char *device);
struct netrom_neighbor *find_neigh(int addr, struct netrom_neighbor *list);
struct netrom_node *find_node(char *address, struct netrom_node *list);
int nr_config_load_ports(void);

#define EACH(entry, list) for (; (list) != NULL; entry((list)), (list) = (list)->next)

#define TABLE(kind, entry, reader, free) \
	do { \
		errno = EDOM; \
		struct kind *list_ = reader(); \
		struct kind *at_ = list_; \
		printf("== " #reader " %s %s\n", list_ == NULL ? "NULL" : "list", \
		    strerrorname_np(errno)); \
		EACH(entry, at_); \
		free(list_); \
	} while (0)
