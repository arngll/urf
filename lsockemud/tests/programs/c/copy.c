/* SPDX-License-Identifier: ISC */

#include <unistd.h>

int main(void)
{
	char line[256];
	ssize_t length = read(0, line, sizeof line);

	if (length <= 0)
		return 1;
	return write(1, line, length) == length ? 0 : 1;
}
