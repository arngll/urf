/* SPDX-License-Identifier: ISC */

#include <stdlib.h>
#include <termios.h>

#include "programs.h"

extern int tty_raw(int fd, int handshake);
extern int tty_speed(int fd, int speed);
extern int tty_is_locked(char *tty);
extern int tty_lock(char *tty);
extern int tty_unlock(char *tty);

static const char *set(int flag)
{
	return flag != 0 ? "set" : "clear";
}

static void line(int fd)
{
	struct termios line;

	if (tcgetattr(fd, &line) < 0)
		exit(1);
	printf("  ICANON %s ECHO %s ISIG %s\n", set(line.c_lflag & ICANON),
	    set(line.c_lflag & ECHO), set(line.c_lflag & ISIG));
	printf("  ICRNL %s IXON %s OPOST %s\n", set(line.c_iflag & ICRNL),
	    set(line.c_iflag & IXON), set(line.c_oflag & OPOST));
	printf("  CS8 %s PARENB %s CREAD %s CLOCAL %s CRTSCTS %s\n",
	    set((line.c_cflag & CSIZE) == CS8), set(line.c_cflag & PARENB),
	    set(line.c_cflag & CREAD), set(line.c_cflag & CLOCAL), set(line.c_cflag & CRTSCTS));
	printf("  VMIN %d VTIME %d\n", line.c_cc[VMIN], line.c_cc[VTIME]);
}

static void speed(int fd, speed_t expected)
{
	struct termios line;

	if (tcgetattr(fd, &line) < 0)
		exit(1);
	printf("  output %s input %s\n", cfgetospeed(&line) == expected ? "as asked" : "different",
	    cfgetispeed(&line) == expected ? "as asked" : "different");
}

int main(void)
{
	char absent[] = "/dev/librax25-no-such-line";
	int control = posix_openpt(O_RDWR | O_NOCTTY);
	int ends[2];
	int fd;

	if (control < 0 || grantpt(control) < 0 || unlockpt(control) < 0 || pipe(ends) < 0)
		return 1;
	fd = open(ptsname(control), O_RDWR | O_NOCTTY);
	if (fd < 0)
		return 1;
	printf("tty_raw with handshaking: %d\n", tty_raw(fd, 1));
	line(fd);
	printf("tty_raw without: %d\n", tty_raw(fd, 0));
	line(fd);
	printf("tty_speed 9600: %d\n", tty_speed(fd, 9600));
	speed(fd, B9600);
	printf("tty_speed 115200: %d\n", tty_speed(fd, 115200));
	speed(fd, B115200);
	printf("tty_speed 0: %d\n", tty_speed(fd, 0));
	printf("tty_speed -9600: %d\n", tty_speed(fd, -9600));
	speed(fd, B115200);
	printf("a pipe: tty_raw %d tty_speed %d\n", tty_raw(ends[0], 0), tty_speed(ends[0], 9600));
	printf("no descriptor: tty_raw %d tty_speed %d\n", tty_raw(-1, 0), tty_speed(-1, 9600));
	printf("a free line: tty_is_locked %d tty_unlock %d\n", tty_is_locked(absent),
	    tty_unlock(absent));
	printf("null: tty_is_locked %d tty_lock %d tty_unlock %d\n", tty_is_locked(NULL),
	    tty_lock(NULL), tty_unlock(NULL));
	return 0;
}
