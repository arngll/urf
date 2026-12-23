/* SPDX-License-Identifier: ISC */

#include <netax25/ax25io.h>
#include <netax25/axcommon.h>
#include <netax25/axconfig.h>
#include <netax25/axlib.h>
#include <netax25/axmon.h>
#include <netax25/daemon.h>
#include <netax25/nrconfig.h>
#include <netax25/procutils.h>
#include <netax25/rsconfig.h>
#include <netax25/ttyutils.h>
#include <stdio.h>

#define FUNCTION(name) { #name, (void (*)(void))name }

static const struct {
	const char *name;
	void (*function)(void);
} functions[] = {
	FUNCTION(ax25_aton),
	FUNCTION(ax25_aton_arglist),
	FUNCTION(ax25_aton_arglist_or_exit),
	FUNCTION(ax25_aton_entry),
	FUNCTION(ax25_aton_entry_or_exit),
	FUNCTION(ax25_aton_or_exit),
	FUNCTION(ax25_cmp),
	FUNCTION(ax25common_config_load),
	FUNCTION(ax25common_default_config),
	FUNCTION(ax25_config_get_addr),
	FUNCTION(ax25_config_get_baud),
	FUNCTION(ax25_config_get_conf_dev),
	FUNCTION(ax25_config_get_desc),
	FUNCTION(ax25_config_get_dev),
	FUNCTION(ax25_config_get_name),
	FUNCTION(ax25_config_get_next),
	FUNCTION(ax25_config_get_paclen),
	FUNCTION(ax25_config_get_port),
	FUNCTION(ax25_config_get_window),
	FUNCTION(ax25_config_kernel_ports),
	FUNCTION(ax25_config_load_ports),
	FUNCTION(ax25_config_port_is_kernel),
	FUNCTION(ax25_config_ports_file),
	FUNCTION(ax25_ntoa),
	FUNCTION(ax25_port_info),
	FUNCTION(ax25_port_number),
	FUNCTION(ax25_validate),
	FUNCTION(axio_cmpeol),
	FUNCTION(axio_compr),
	FUNCTION(axio_end),
	FUNCTION(axio_end_all),
	FUNCTION(axio_eolmode),
	FUNCTION(axio_flush),
	FUNCTION(axio_getc),
	FUNCTION(axio_getline),
	FUNCTION(axio_gets),
	FUNCTION(axio_init),
	FUNCTION(axio_paclen),
	FUNCTION(axio_printf),
	FUNCTION(axio_putc),
	FUNCTION(axio_puts),
	FUNCTION(axio_tn_do_linemode),
	FUNCTION(axio_tnmode),
	FUNCTION(axio_tn_will_echo),
	FUNCTION(axio_tn_wont_echo),
	FUNCTION(axmon_alive),
	FUNCTION(axmon_close),
	FUNCTION(axmon_framed),
	FUNCTION(axmon_open),
	FUNCTION(axmon_open_mask),
	FUNCTION(axmon_poll),
	FUNCTION(axmon_read),
	FUNCTION(axmon_retire),
	FUNCTION(axmon_source_name),
	FUNCTION(daemon_start),
	FUNCTION(find_link),
	FUNCTION(find_neigh),
	FUNCTION(find_node),
	FUNCTION(free_proc_ax25),
	FUNCTION(free_proc_ax25_route),
	FUNCTION(free_proc_nr),
	FUNCTION(free_proc_nr_neigh),
	FUNCTION(free_proc_nr_nodes),
	FUNCTION(free_proc_rs),
	FUNCTION(free_proc_rs_neigh),
	FUNCTION(free_proc_rs_nodes),
	FUNCTION(free_proc_rs_routes),
	FUNCTION(get_call),
	FUNCTION(nr_config_get_addr),
	FUNCTION(nr_config_get_alias),
	FUNCTION(nr_config_get_desc),
	FUNCTION(nr_config_get_dev),
	FUNCTION(nr_config_get_name),
	FUNCTION(nr_config_get_next),
	FUNCTION(nr_config_get_paclen),
	FUNCTION(nr_config_get_port),
	FUNCTION(nr_config_load_ports),
	FUNCTION(read_proc_ax25),
	FUNCTION(read_proc_ax25_route),
	FUNCTION(read_proc_nr),
	FUNCTION(read_proc_nr_neigh),
	FUNCTION(read_proc_nr_nodes),
	FUNCTION(read_proc_rs),
	FUNCTION(read_proc_rs_neigh),
	FUNCTION(read_proc_rs_nodes),
	FUNCTION(read_proc_rs_routes),
	FUNCTION(rose_aton),
	FUNCTION(rose_cmp),
	FUNCTION(rose_ntoa),
	FUNCTION(rs_config_get_addr),
	FUNCTION(rs_config_get_desc),
	FUNCTION(rs_config_get_dev),
	FUNCTION(rs_config_get_name),
	FUNCTION(rs_config_get_next),
	FUNCTION(rs_config_get_paclen),
	FUNCTION(rs_config_get_port),
	FUNCTION(rs_config_load_ports),
	FUNCTION(strlwr),
	FUNCTION(strupr),
	FUNCTION(tty_is_locked),
	FUNCTION(tty_lock),
	FUNCTION(tty_raw),
	FUNCTION(tty_speed),
	FUNCTION(tty_unlock),
};

int main(void)
{
	size_t count = sizeof functions / sizeof functions[0];

	for (size_t i = 0; i < count; i++)
		if (functions[i].function == NULL)
			printf("%s has no address\n", functions[i].name);
	printf("%zu functions\n", count);
	printf("null_ax25_address:");
	for (size_t i = 0; i < sizeof null_ax25_address; i++)
		printf(" %02x", (unsigned char)null_ax25_address.ax25_call[i]);
	putchar('\n');
	return 0;
}
