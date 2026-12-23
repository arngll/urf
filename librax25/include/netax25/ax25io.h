/* SPDX-License-Identifier: ISC */

/*
 * cbindgen generated this file from librax25's Rust source.  To regenerate
 * it, run this in the directory librax25:
 *
 *	cbindgen --config cbindgen/ax25io.toml --output include/netax25/ax25io.h cbindgen/ax25io.rs
 */

#ifndef RAX25_NETAX25_AX25IO_H
#define RAX25_NETAX25_AX25IO_H


#define AX25_EOL "\r"
#define NETROM_EOL AX25_EOL
#define ROSE_EOL AX25_EOL
#define INET_EOL "\r\n"
#define UNSPEC_EOL "\n"

#define AXBUFLEN 4096

#define INTERNAL_EOL 8889

#define EOLMODE_TEXT 0

#define EOLMODE_BINARY 1

#define EOLMODE_GW 2

#define ZERR_STREAM_END 1024

#define ZERR_STREAM_ERROR 1025

#define ZERR_DATA_ERROR 1026

#define ZERR_MEM_ERROR 1027

#define ZERR_BUF_ERROR 1028

#define ZERR_UNKNOWN 1029

struct ax25io_s {
        int ifd;
        int ofd;
        char eol[4];
        int eolmode;
        int telnetmode;
        int tn_echo;
        int tn_linemode;
        int size;
        int paclen;
        unsigned char ibuf[AXBUFLEN];
        unsigned char obuf[AXBUFLEN];
        unsigned char gbuf[AXBUFLEN];
        int gbuf_usage;
        int iptr;
        int optr;
        void *zptr;
        struct ax25io_s *next;
};

typedef struct ax25io_s ax25io;

#ifdef __cplusplus
extern "C" {
#endif // __cplusplus

struct ax25io_s *axio_init(int input, int output, int packet_length, char *eol);

void axio_end(struct ax25io_s *io);

void axio_end_all(void);

int axio_compr(struct ax25io_s *io, int on);

int axio_paclen(struct ax25io_s *io, int length);

int axio_eolmode(struct ax25io_s *io, int mode);

int axio_cmpeol(struct ax25io_s *one, struct ax25io_s *other);

int axio_tnmode(struct ax25io_s *io, int on);

int axio_tn_do_linemode(struct ax25io_s *io);

int axio_tn_will_echo(struct ax25io_s *io);

int axio_tn_wont_echo(struct ax25io_s *io);

int axio_flush(struct ax25io_s *io);

int axio_putc(int value, struct ax25io_s *io);

int axio_puts(const char *text, struct ax25io_s *io);

int axio_printf(struct ax25io_s *io, const char *format, ...);

int axio_getc(struct ax25io_s *io);

int axio_gets(char *buffer, int room, struct ax25io_s *io);

char *axio_getline(struct ax25io_s *io);

#ifdef __cplusplus
}  // extern "C"
#endif  // __cplusplus

#endif  /* RAX25_NETAX25_AX25IO_H */
