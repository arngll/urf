/* SPDX-License-Identifier: ISC */

#include <arpa/inet.h>
#include <linux/if_ether.h>
#include <linux/if_packet.h>
#include <sys/ioctl.h>
#include <sys/syscall.h>

#include "programs.h"

#define FRAMES 100
#define RAW_WAITING 85
#define ROOM 512

static volatile size_t room = ROOM;
static volatile size_t too_long = 2 * ROOM;

static const unsigned char header[] = {
	0x00, 0x84, 0x8a, 0x82, 0x86, 0x9e, 0x9c, 0xe0, 0x96,
	0xb4, 0x64, 0xb0, 0x40, 0x40, 0x63, 0x03, 0xf0,
};

static int packet_socket(const char *call, int type)
{
	int fd;

	OPEN(call, fd, socket(AF_PACKET, type, htons(ETH_P_AX25)));
	return fd;
}

static void frame_of(const unsigned char *frame, ssize_t length)
{
	if (length > 0)
		octets("frame", frame, length);
}

static void heard_pkt(int fd)
{
	unsigned char frame[ROOM];
	struct sockaddr_pkt address;
	socklen_t length = sizeof address;
	ssize_t received = -1;

	memset(&address, 0xee, sizeof address);
	CALL("recvfrom", received = recvfrom(fd, frame, room, 0, (struct sockaddr *)&address,
	    &length));
	printf("  address length: %u\n", (unsigned)length);
	printf("  hardware: %u device: %.14s protocol: %#06x\n", address.spkt_family,
	    (const char *)address.spkt_device, ntohs(address.spkt_protocol));
	frame_of(frame, received);
}

static void heard_pkt_short(int fd)
{
	unsigned char frame[ROOM];
	unsigned char address[8];
	socklen_t length = 4;
	ssize_t received = -1;

	memset(address, 0xee, sizeof address);
	CALL("recvfrom(4 octets of address)", received = recvfrom(fd, frame, room, 0,
	    (struct sockaddr *)address, &length));
	printf("  address length: %u\n", (unsigned)length);
	octets("address", address, sizeof address);
	frame_of(frame, received);
}

static void described(const struct msghdr *message, ssize_t received)
{
	const struct sockaddr_ll *address = message->msg_name;

	printf("  namelen: %u controllen: %zu flags: %#x\n", (unsigned)message->msg_namelen,
	    (size_t)message->msg_controllen, (unsigned)message->msg_flags);
	printf("  family: %u protocol: %#06x ifindex: %#x hatype: %u pkttype: %u halen: %u\n",
	    address->sll_family, ntohs(address->sll_protocol), (unsigned)address->sll_ifindex,
	    address->sll_hatype, address->sll_pkttype, address->sll_halen);
	frame_of(((const struct iovec *)message->msg_iov)->iov_base, received);
}

static void heard_ll(const char *call, int fd, size_t frame_room, int flags)
{
	unsigned char frame[ROOM];
	struct sockaddr_ll address;
	unsigned char control[64];
	struct iovec data = { .iov_base = frame, .iov_len = frame_room };
	struct msghdr message = {
		.msg_name = &address,
		.msg_namelen = sizeof address,
		.msg_iov = &data,
		.msg_iovlen = 1,
		.msg_control = control,
		.msg_controllen = sizeof control,
		.msg_flags = -1,
	};
	ssize_t received = -1;

	memset(&address, 0xee, sizeof address);
	CALL(call, received = recvmsg(fd, &message, flags));
	described(&message, received);
}

static void heard_many(int fd)
{
	unsigned char frames[2][ROOM];
	struct sockaddr_ll addresses[2];
	unsigned char controls[2][64];
	struct iovec data[2];
	struct mmsghdr messages[2];
	int received = -1;

	memset(addresses, 0xee, sizeof addresses);
	memset(messages, 0, sizeof messages);
	for (int i = 0; i < 2; i++) {
		data[i] = (struct iovec){ .iov_base = frames[i], .iov_len = sizeof frames[i] };
		messages[i].msg_hdr = (struct msghdr){
			.msg_name = &addresses[i],
			.msg_namelen = sizeof addresses[i],
			.msg_iov = &data[i],
			.msg_iovlen = 1,
			.msg_control = controls[i],
			.msg_controllen = sizeof controls[i],
		};
	}
	CALL("recvmmsg", received = recvmmsg(fd, messages, 2, 0, NULL));
	for (int i = 0; i < received; i++) {
		printf("  [%d] length: %u\n", i, messages[i].msg_len);
		described(&messages[i].msg_hdr, messages[i].msg_len);
	}
}

static void waiting_of(int fd)
{
	int waiting = -1;

	CALL("ioctl(TIOCINQ)", ioctl(fd, TIOCINQ, &waiting));
	printf("  waiting: %d\n", waiting);
}

static void until_waiting(int fd, int total)
{
	int waiting = 0;

	while (syscall(SYS_ioctl, fd, FIONREAD, &waiting) == 0 && waiting < total)
		usleep(1000);
}

static ssize_t received_in_turn(int fd, int turn)
{
	unsigned char frame[ROOM];
	struct sockaddr_ll address;
	socklen_t length = sizeof address;
	struct iovec data = { .iov_base = frame, .iov_len = sizeof frame };
	struct mmsghdr message = {
		.msg_hdr = {
			.msg_name = &address,
			.msg_namelen = sizeof address,
			.msg_iov = &data,
			.msg_iovlen = 1,
		},
	};

	switch (turn % 5) {
	case 0:
		return read(fd, frame, room);
	case 1:
		return recvfrom(fd, frame, room, 0, NULL, NULL);
	case 2:
		return recvfrom(fd, frame, room, 0, (struct sockaddr *)&address, &length);
	case 3:
		return recvmsg(fd, &message.msg_hdr, 0);
	default:
		return recvmmsg(fd, &message, 1, 0, NULL) == 1 ? (ssize_t)message.msg_len : -1;
	}
}

static void packet(void)
{
	int fd = packet_socket("socket(AF_PACKET, SOCK_PACKET, htons(ETH_P_AX25))", SOCK_PACKET);

	heard_pkt(fd);
	heard_pkt_short(fd);
	CALL("close", close(fd));
}

static void raw(void)
{
	int fd = packet_socket("socket(AF_PACKET, SOCK_RAW, htons(ETH_P_AX25))", SOCK_RAW);

	until_waiting(fd, RAW_WAITING);
	waiting_of(fd);
	heard_ll("recvmsg(MSG_PEEK)", fd, ROOM, MSG_PEEK);
	heard_ll("recvmsg", fd, ROOM, 0);
	heard_ll("recvmsg(8 octets)", fd, 8, 0);
	heard_many(fd);
	waiting_of(fd);
	CALL("close", close(fd));
}

static void plain(void)
{
	unsigned char frame[ROOM];
	ssize_t received = -1;
	int frames = 0;
	int open_before = descriptors_open();
	int fd = packet_socket("socket(AF_PACKET, SOCK_PACKET, htons(ETH_P_AX25))", SOCK_PACKET);

	printf("  descriptors gained: %d\n", descriptors_open() - open_before);
	CALL("read", received = read(fd, frame, room));
	frame_of(frame, received);
	CALL("recvfrom(NULL)", received = recvfrom(fd, frame, room, 0, NULL, NULL));
	frame_of(frame, received);
	for (int turn = 0; turn < FRAMES; turn++)
		frames += received_in_turn(fd, turn) > 0;
	printf("frames: %d\n", frames);
	printf("  descriptors gained: %d\n", descriptors_open() - open_before);
	CALL("close", close(fd));
}

static void framed(unsigned char *frame, const char *info)
{
	memcpy(frame, header, sizeof header);
	memcpy(frame + sizeof header, info, 2);
}

static void send_frames(void)
{
	static unsigned char huge[70000];
	unsigned char frames[4][sizeof header + 2];
	struct sockaddr ax0 = { .sa_family = AF_PACKET, .sa_data = "ax0" };
	struct iovec halves[2] = {
		{ .iov_base = frames[1], .iov_len = sizeof header },
		{ .iov_base = frames[1] + sizeof header, .iov_len = 2 },
	};
	struct msghdr message = {
		.msg_name = &ax0,
		.msg_namelen = sizeof ax0,
		.msg_iov = halves,
		.msg_iovlen = 2,
	};
	struct iovec wholes[2] = {
		{ .iov_base = frames[2], .iov_len = sizeof frames[2] },
		{ .iov_base = frames[3], .iov_len = sizeof frames[3] },
	};
	struct mmsghdr messages[2] = {
		{ .msg_hdr = { .msg_name = &ax0, .msg_namelen = sizeof ax0, .msg_iov = &wholes[0],
		    .msg_iovlen = 1 } },
		{ .msg_hdr = { .msg_name = &ax0, .msg_namelen = sizeof ax0, .msg_iov = &wholes[1],
		    .msg_iovlen = 1 } },
	};
	int fd = packet_socket("socket(AF_PACKET, SOCK_PACKET, htons(ETH_P_AX25))", SOCK_PACKET);

	framed(frames[0], "hi");
	framed(frames[1], "ho");
	framed(frames[2], "ha");
	framed(frames[3], "he");
	CALL("sendto", sendto(fd, frames[0], sizeof frames[0], 0, &ax0, sizeof ax0));
	CALL("sendmsg", sendmsg(fd, &message, 0));
	CALL("sendmmsg", sendmmsg(fd, messages, 2, 0));
	printf("  lengths: %u %u\n", messages[0].msg_len, messages[1].msg_len);
	CALL("sendto(no address)", sendto(fd, frames[0], sizeof frames[0], 0, NULL, 0));
	memcpy(huge, frames[0], sizeof frames[0]);
	CALL("sendto(70000 octets)", sendto(fd, huge, sizeof huge, 0, &ax0, sizeof ax0));
	CALL("close", close(fd));
}

static void overflow(void)
{
	unsigned char frame[ROOM];

	CALL("recvfrom", recvfrom(-1, frame, too_long, 0, NULL, NULL));
}

int main(int argc, char **argv)
{
	setvbuf(stdout, NULL, _IOLBF, 0);
	if (argc == 2 && strcmp(argv[1], "packet") == 0)
		packet();
	else if (argc == 2 && strcmp(argv[1], "raw") == 0)
		raw();
	else if (argc == 2 && strcmp(argv[1], "plain") == 0)
		plain();
	else if (argc == 2 && strcmp(argv[1], "send") == 0)
		send_frames();
	else if (argc == 2 && strcmp(argv[1], "overflow") == 0)
		overflow();
	else
		return 2;
	return 0;
}
