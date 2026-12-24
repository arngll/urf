/* SPDX-License-Identifier: ISC */

#include <unistd.h>

int main(void)
{
	static const char greeting[] = "greetings from ax25d\r";
	char line[256];
	ssize_t length;

	if (write(1, greeting, sizeof greeting - 1) != sizeof greeting - 1)
		return 1;
	length = read(0, line, sizeof line);
	if (length <= 0)
		return 1;
	return write(1, line, length) == length ? 0 : 1;
}
