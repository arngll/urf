# Reading an APRS position

APRS sends a position in one of two forms.  The uncompressed form gives
latitude and longitude as text, in degrees and minutes, and the
compressed form packs both into 13 bytes with the symbol and, usually, a
course and speed or an altitude.  This document records how aprsd reads
the parts of a position that the specification, APRS101, leaves open or
that other programs read differently.

## The course in a compressed position

A compressed position gives the course in one byte, `c`, and the course
is (`c` − 33) × 4 degrees.  The lowest value is `!`, which gives 0.  In
the uncompressed course and speed extension, 0 degrees means that the
course is unknown and north is written as 360.  A compressed course has
no value for an unknown course, since a station with no course to give
sends a space in place of the byte, so a `!` is a known course, due
north.  aprsd reads it as 360, which means the same in both forms.
LinBPQ and Direwolf read the byte in the same way.  This was the owner's
decision on 2026-10-15.

## The overlay in a compressed position

A symbol is a table and a code.  In place of a table, a station may send
an overlay, a digit or a capital letter to be drawn over the symbol.  A
digit cannot stand first in a compressed position, because a position
that begins with a digit is an uncompressed one.  A compressed position
therefore writes the overlays `0` to `9` as the letters `a` to `j`, and
aprsd turns them back into digits.  The rest of the program sees the same
symbol in either form.

## The types

`Symbol` and `Course` in `aprsd_client` and `Ambiguity` in `urf::geo`
each hold only the values that APRS allows.  A
symbol has a table of `/`, `\`, a digit or a capital letter, and a
printable code.  A course is 0 to 360 degrees, with 0 for unknown.  An
ambiguity is the number of digits, 0 to 4, that the sender left out of
the position.  `Ambiguity` is defined in `urf::geo` with `Position`,
which the station's configuration uses too; `aprsd_client::geo` has
the distance, the bearing and the Maidenhead locator.  `Symbol`, `Course` and `Ambiguity` are made with
`TryFrom`, both from a packet and from a message of the APRS interface,
so a value out of range is refused where it is read and the code after
that does not check it again.
