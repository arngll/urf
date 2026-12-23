#!/bin/sh
# proptests-test.sh — specification for the codec property check in
# proptests.jq.  Each case states the exact result.  Emits JSON;
# exit 0 = every case holds, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

fixture=$(mktemp -d) || exit 1
trap 'rm -rf "$fixture"' EXIT
cat >"$fixture/a.rs" <<'EOF'
struct Hdlc;
impl Hdlc {
    fn push_bit(&mut self, bit: bool) -> Option<u8> { None }
}
struct Kiss;
impl Kiss {
    fn deframe(&mut self, byte: u8) {}
}
struct Path;
impl Path {
    fn deframe(&mut self, soft: &[f32], events: &mut Vec<u8>) {}
}
struct Soft;
impl Soft {
    fn decode(&mut self, symbol: &f32) -> Option<bool> { None }
}
struct Wire;
struct Station;
impl TryFrom<&Wire> for Station {
    type Error = ();
    fn try_from(wire: &Wire) -> Result<Self, ()> { Err(()) }
}
impl From<Station> for Wire {
    fn from(station: Station) -> Self { Wire }
}
struct Byte;
struct Pid;
impl TryFrom<Byte> for Pid {
    type Error = ();
    fn try_from(byte: Byte) -> Result<Self, ()> { Err(()) }
}
impl From<Pid> for Byte {
    fn from(pid: Pid) -> Self { Byte }
}
struct OneWay;
impl TryFrom<u32> for OneWay {
    type Error = ();
    fn try_from(n: u32) -> Result<Self, ()> { Err(()) }
}
struct Shown;
impl From<Shown> for String {
    fn from(shown: Shown) -> Self { String::new() }
}
EOF
cat >"$fixture/b.rs" <<'EOF'
fn parse(message: &[u8]) -> Option<Head> { None }
fn parse_upper(packet: &Packet<'_>) -> Option<Head> { None }
fn parse_line(line: &str) -> Option<Head> { None }
fn header(bytes: &[u8]) -> Option<(Head, &[u8])> { None }
fn write(head: &Head) -> Vec<u8> { Vec::new() }
fn write_onto(head: &Head, out: &mut Vec<u8>) -> Result<(), Error> { Ok(()) }
fn write_through(data: &[u8]) -> Result<(), Error> { Ok(()) }
fn relink(packet: &[u8]) -> Result<Vec<u8>, Error> { Err(Error) }
fn checksum(bytes: &[u8]) -> u16 { 0 }
fn compress(packet: &[u8]) -> Vec<u8> { Vec::new() }
fn decompress(bytes: &[u8]) -> Result<Vec<u8>, Error> { Err(Error) }
fn unpack(frame: &[u8]) -> Result<Unpacked<'_>, Error> { Err(Error) }
fn udp_compressed(payload: &[u8]) -> Option<Vec<u8>> { None }
fn cut(datagram: &[u8], tag: u16) -> Vec<Vec<u8>> { Vec::new() }
fn cut_line(line: &str) -> (&str, &str) { ("", "") }
EOF
cat >"$fixture/c.rs" <<'EOF'
struct Eui([u8; 6]);
impl Eui {
    fn octets(self) -> [u8; 6] { self.0 }
}
impl From<[u8; 6]> for Eui {
    fn from(octets: [u8; 6]) -> Self { Self(octets) }
}
struct Key([u8; 32]);
impl From<[u8; 32]> for Key {
    fn from(octets: [u8; 32]) -> Self { Self(octets) }
}
EOF
cat >"$fixture/d.rs" <<'EOF'
struct Device;
impl Device {
    async fn read(&self) -> io::Result<Bytes> { Err(Error) }
    async fn write(&self, packet: &[u8]) -> io::Result<()> { Ok(()) }
}
struct Head;
impl Head {
    async fn read(input: &mut Input) -> Result<Self, Error> { Err(Error) }
}
struct Line;
impl Line {
    fn write(&self, packet: Bytes) -> Result<(), Error> { Ok(()) }
}
struct Tail;
impl Tail {
    fn write(&self, out: &mut BytesMut) -> Result<(), Error> { Ok(()) }
}
struct Sender;
impl Sender {
    fn frame(&self, payload: Bytes) -> Send { Send }
}
struct Beacon;
impl Beacon {
    fn frame(&self) -> (Info, Vec<u8>) { (Info, Vec::new()) }
}
EOF
codecs() {
  (cd "$fixture" && ast-grep scan --rule "$OLDPWD/tools/proptests-codecs.yml" --json=stream "$1") |
    jq -s -c '[.[] | "\(.file)::\(.metaVariables.single.T.text)"] | unique'
}
found=$(codecs a.rs)
functions=$(codecs b.rs)
octets=$(codecs c.rs)
methods=$(codecs d.rs)

report=$(jq -nc -L tools --argjson found "${found:-null}" \
  --argjson functions "${functions:-null}" --argjson octets "${octets:-null}" \
  --argjson methods "${methods:-null}" '
  include "proptests";
  def tested: {round_trip: "p a::rt", never_panics: "p a::np"};
  def tests: ["p a::rt", "p a::np"];
  def enough: [{file: "a.rs", cases: 1024}];
  [
    {name: "every codec registered and tested",
     got: check({"a.rs::A": tested, "a.rs::B": {covered_by: "a.rs::A"},
                 "a.rs::C": {not_a_codec: "a window, not bytes"}};
                ["a.rs::A", "a.rs::B", "a.rs::C"]; tests; enough),
     want: {blocked: false, codecs: 3, problems: []}},

    {name: "a codec nobody registered",
     got: check({"a.rs::A": tested}; ["a.rs::A", "b.rs::New"]; tests; enough),
     want: {blocked: true, codecs: 1, problems: [
       {codec: "b.rs::New", problem: "not registered"}]}},

    {name: "a registered codec that is gone",
     got: check({"a.rs::A": tested, "a.rs::Old": tested}; ["a.rs::A"]; tests; enough),
     want: {blocked: true, codecs: 2, problems: [
       {codec: "a.rs::Old", problem: "no such codec"}]}},

    {name: "a named test that does not exist",
     got: check({"a.rs::A": {round_trip: "p a::rt", never_panics: "p a::gone"}};
                ["a.rs::A"]; tests; enough),
     want: {blocked: true, codecs: 1, problems: [
       {codec: "a.rs::A", problem: "no test p a::gone"}]}},

    {name: "a codec with only one of its properties",
     got: check({"a.rs::A": {round_trip: "p a::rt"}}; ["a.rs::A"]; tests; enough),
     want: {blocked: true, codecs: 1, problems: [
       {codec: "a.rs::A", problem: "no never_panics property"}]}},

    {name: "covered by a codec that is not tested",
     got: check({"a.rs::A": {covered_by: "a.rs::Z"}}; ["a.rs::A"]; tests; enough),
     want: {blocked: true, codecs: 1, problems: [
       {codec: "a.rs::A", problem: "covered by a.rs::Z, which is not tested"}]}},

    {name: "a decoder with no encoder needs only its never-panic property and a reason",
     got: check({"a.rs::A": {decode_only: "written by the sealing, not by A", never_panics: "p a::np"},
                 "a.rs::B": {decode_only: "no encoder"}};
                ["a.rs::A", "a.rs::B"]; tests; enough),
     want: {blocked: true, codecs: 2, problems: [
       {codec: "a.rs::B", problem: "no never_panics property"}]}},

    {name: "a property file that runs too few cases",
     got: check({"a.rs::A": tested}; ["a.rs::A"]; tests;
                [{file: "a.rs", cases: 1024}, {file: "b.rs", cases: 256}]),
     want: {blocked: true, codecs: 1, problems: [
       {codec: null, problem: "b.rs runs 256 cases, fewer than 1024"}]}},

    {name: "the registry narrows to the crates scanned",
     got: scoped({"c/src/a.rs::A": tested, "c/sub/src/a.rs::B": tested, "c/srcx.rs::C": tested};
                 ["c/src"]) | keys,
     want: ["c/src/a.rs::A"]},

    {name: "a bit or byte stream step is a codec only when it takes a bit or a byte, and a TryFrom is one only beside the From back",
     got: $found,
     want: ["a.rs::Hdlc", "a.rs::Kiss", "a.rs::Pid", "a.rs::Soft", "a.rs::Station"]},

    {name: "a free function that parses, writes, relinks, compresses or cuts is a codec when it takes or gives bytes",
     got: $functions,
     want: ["b.rs::compress", "b.rs::cut", "b.rs::decompress", "b.rs::header", "b.rs::parse",
            "b.rs::parse_upper", "b.rs::relink", "b.rs::udp_compressed", "b.rs::unpack",
            "b.rs::write", "b.rs::write_onto"]},

    {name: "a type made from octets is a codec when it gives them back",
     got: $octets,
     want: ["c.rs::Eui"]},

    {name: "a method that moves bytes to or from an open device or link, or makes a frame of no bytes, is no codec",
     got: $methods,
     want: ["d.rs::Beacon", "d.rs::Head", "d.rs::Tail"]}
  ]
  | map(select(.got != .want) | {name, got, want}) as $failures
  | {cases: length, failed: ($failures | length), failures: $failures,
     blocked: ($failures | length > 0)}
  | ., if .blocked then "" | halt_error(2) else empty end
' 2>&1)
status=$?
if printf '%s' "$report" | jq -e 'objects' >/dev/null 2>&1; then
  printf '%s\n' "$report"
  exit $status
fi
jq -nc --arg error "$report" '{blocked: true, error: $error}'
exit 2
