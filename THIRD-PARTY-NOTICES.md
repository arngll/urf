# Third-party notices

This repository is licensed under the ISC license in `LICENSE`.  Parts
of timberwolf's modem follow the design of two other projects, whose
licenses ask that their notices be kept.  The code is our own; what was
taken is described under each project.  The ARNGLL addresses and frame
types follow a third project, some of them closely, and its notice is
kept for the same reason.  What two FlexNet nodes send each other was
learned from a fourth, and its notice is kept as well.

## pymodem

The AFSK receiver in `timberwolf/modem/src/afsk` takes its filter
settings and the order of its stages from pymodem's `AFSKModem` and its
`afsk_1200_ax25_super_opt` configuration: the input band of 900 to
2500 Hz and its span, the 1400 Hz low-pass after the correlators and
its span, the rule for the number of taps, and the arrangement of a
bandpass, two quadrature correlators, their magnitudes, and a low-pass
on the difference.  Tone pairs of its chains, such as 1600 and 1800 Hz,
are among those of the diversity paths in
`timberwolf/modem/src/pipeline.rs`.
`docs/timberwolf/design/modem-composition.md` describes what is
pymodem's and what is ours.

    MIT License

    Copyright (c) 2024 Nino Carrillo

    Permission is hereby granted, free of charge, to any person obtaining a copy
    of this software and associated documentation files (the "Software"), to deal
    in the Software without restriction, including without limitation the rights
    to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
    copies of the Software, and to permit persons to whom the Software is
    furnished to do so, subject to the following conditions:

    The above copyright notice and this permission notice shall be included in all
    copies or substantial portions of the Software.

    THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
    IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
    FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
    AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
    LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
    OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
    SOFTWARE.

## SciPy

The windowed-sinc filter design in `timberwolf/modem/src/filter.rs`
(`windowed_sinc`) and the reference it is tested against in
`timberwolf/modem/src/strategy.rs` follow the steps of SciPy's
`scipy.signal.firwin`: band edges as fractions of the Nyquist
frequency, the difference of two scaled sinc functions measured from
the middle tap, the window, and scaling by the response at zero
frequency for a low-pass or at the center of the band for a bandpass.

    Copyright (c) 2001-2002 Enthought, Inc. 2003, SciPy Developers.
    All rights reserved.

    Redistribution and use in source and binary forms, with or without
    modification, are permitted provided that the following conditions
    are met:

    1. Redistributions of source code must retain the above copyright
       notice, this list of conditions and the following disclaimer.

    2. Redistributions in binary form must reproduce the above
       copyright notice, this list of conditions and the following
       disclaimer in the documentation and/or other materials provided
       with the distribution.

    3. Neither the name of the copyright holder nor the names of its
       contributors may be used to endorse or promote products derived
       from this software without specific prior written permission.

    THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
    "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
    LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
    A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
    OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
    SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
    LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
    DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
    THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
    (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
    OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

## arngll-rust

The HAM-64 addresses in `urf/src/arngll` follow arngll-rust's `hamaddr`
crate.  `ham_char.rs` is adapted from its `ham_char.rs`: the `HamChar`
type with its `NUL` and `ESC` characters, the conversion from an ASCII
byte and the table for the conversion back, and the three-character
chunk with its conversions to and from a 16-bit number.  `ham_addr.rs`
and `eui.rs` take the names of their types and of several methods from
its `ham_addr.rs` and `eui.rs`.  The ARNGLL frame types in
`packetd/protocol/src/arngll/frame.rs` were written from the ARNGLL
specification with arngll-rust's `arngll/src/frame_info.rs` read beside
it, and their tests take sample frames from it: the stations X1X and
HUXLEY and the payload `Payload`.

    MIT License

    Copyright (c) 2022, The ARNGLL-Rust Authors.

    Permission is hereby granted, free of charge, to any person obtaining
    a copy of this software and associated documentation files (the
    "Software"), to deal in the Software without restriction, including
    without limitation the rights to use, copy, modify, merge, publish,
    distribute, sublicense, and/or sell copies of the Software, and to
    permit persons to whom the Software is furnished to do so, subject to
    the following conditions:

    The above copyright notice and this permission notice shall be
    included in all copies or substantial portions of the Software.

    THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
    EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
    MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.
    IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
    CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT,
    TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE
    SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

## FluxNet

FlexNet's protocol between nodes was never published.  FluxNet worked it
out from measurements of an original node, and
`docs/packetd/design/flexnet.md` describes it from FluxNet's source and
notes: the five messages and their encoding, the hello and the turns,
how a link is timed and costed, and the rules by which routes are
chosen, announced, held down and withdrawn.  The FlexNet models in
`docs/packetd/formal/` and the code in `urf/src/flexnet/codec.rs` and
`packetd/protocol/src/flexnet` are written from that document.
`docs/packetd/design/dama.md` takes what a FlexNet/32 DAMA master and
slave do from FluxNet's notes in the same way.  None of FluxNet's code is
translated.

    BSD 3-Clause License

    Copyright (c) 2026, The FluxNet Authors

    Redistribution and use in source and binary forms, with or without
    modification, are permitted provided that the following conditions are met:

    1. Redistributions of source code must retain the above copyright notice, this
       list of conditions and the following disclaimer.

    2. Redistributions in binary form must reproduce the above copyright notice,
       this list of conditions and the following disclaimer in the documentation
       and/or other materials provided with the distribution.

    3. Neither the name of the copyright holder nor the names of its
       contributors may be used to endorse or promote products derived from
       this software without specific prior written permission.

    THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
    AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
    IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
    DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
    FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
    DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
    SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
    CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
    OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
    OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
