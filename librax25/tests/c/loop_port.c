/* SPDX-License-Identifier: ISC */

#include <sys/types.h>

#include "programs.h"

struct ax25common {
	char loop_socket[108];
	int loop_tcp_enabled;
	int loop_tcp_port;
	int group_mode;
	char group_name[64];
	mode_t loop_mode;
};

extern int ax25common_config_load(const char *path, struct ax25common *config);
extern const char *ax25common_default_config(void);

static void loaded(const char *path)
{
	struct ax25common config;
	int result;

	memset(&config, 0x55, sizeof config);
	result = ax25common_config_load(path, &config);
	printf("ax25common_config_load: %d\n", result);
	if (result < 0) {
		printf("  config: %s\n", config.group_mode == 0x55555555 ? "untouched" : "written");
		return;
	}
	printf("  socket \"%s\" tcp %d port %d group %d \"%s\" mode %o\n", config.loop_socket,
	    config.loop_tcp_enabled, config.loop_tcp_port, config.group_mode, config.group_name,
	    config.loop_mode);
}

int main(int argc, char **argv)
{
	if (argc != 2)
		return 2;
	printf("ax25common_default_config: %s\n",
	    strcmp(ax25common_default_config(), argv[1]) == 0 ? "in the directory named" : "elsewhere");
	loaded(argv[1]);
	loaded("/nonexistent/ax25common.conf");
	loaded(NULL);
	printf("no structure: %d\n", ax25common_config_load(argv[1], NULL));
	return 0;
}
