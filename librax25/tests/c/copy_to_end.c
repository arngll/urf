/* SPDX-License-Identifier: ISC */

#include <unistd.h>

int main(void)
{
	char line[256];
	ssize_t length = read(0, line, sizeof line);

	if (length <= 0 || write(1, line, length) != length)
		return 1;
	return read(0, line, sizeof line) == 0 ? 0 : 2;
}
