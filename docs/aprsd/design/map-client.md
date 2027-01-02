# A map client for aprsd

**Status: approved by the owner on 2 January 2027, to be built as
written with the choices it proposes, after `clients.md`, which it
depends on.  Not built yet.**  Issue urf-knn.68.698.

## What it is

A program with a window, run by a person, that shows what aprsd has
heard and lets the person send messages and place objects.  It is a
client of aprsd's interface as `clients.md` proposes it and of nothing
else: it opens no port of packetd, keeps no station of its own and
transmits nothing by itself.  It runs on the station or on another
machine, where it opens a socket that `ssh -L` forwards from the
station.

The window has a map with the stations, objects and their tracks; a
list of stations that can be sorted and searched; one conversation for
each station messages have been exchanged with; and a window of packets
as they are heard.  Everything in it comes from the stream of
`clients.md`, so the window changes when aprsd hears something and not
when a timer asks.

## The toolkit

The owner's preference is Rust and portable, and named egui and iced as
the two to start from.  Both can draw with the GPU through wgpu, which
`timberwolf/gpu` already uses, and both are written for Linux, the Mac
and Windows.  Neither has been tried here, on those or on a BSD.

What decides between them here is the map.  For egui there is
`walkers`, a map widget whose newest release found on 2 January 2027
is 0.56.  By its documentation it fetches raster tiles over HTTP and
keeps them in a cache, reads a local PMTiles file for use with no
network, and draws vector tiles.  Markers and tracks are drawn over it
by the program.  For iced the only map widget
found is `map_iced` at release 0.2, announced on the Rust users' forum
and not examined further.

Proposed: egui with `walkers`.  egui redraws the whole window each
frame, which suits a map whose stations move, and the map widget it
needs exists and has had many releases.  Before anything is built on it the
widget is tried with a few thousand markers while panning and zooming,
since that is where the owner found Xastir slow, and the result is
written here.  If it is not fast enough, the alternative is the same
toolkit with a map drawn by the program itself over the same tiles.

## The map's tiles

As the owner expects and as Xastir does, the program fetches tiles from
a tile server and keeps them on disk, and shows what it has kept when
there is no network.

The tile server is a setting, with OpenStreetMap's as the default.
Its operators' policy binds any program that uses it: the program names
itself in its User-Agent and does not borrow a library's; it keeps
tiles for as long as the server's expiry headers say and at least seven
days, and never asks for a tile with a header that defeats caching; it
fetches what the person looks at and does not download regions in bulk.
The cache is therefore a directory of the person's own that the program
never empties by itself.  A station with no Internet at all can be
given a PMTiles file made elsewhere.

## The choices, as the owner decided them

The owner decided these on 2 January 2027: the first four as proposed,
and the fifth wider than proposed.

1. **The toolkit**: egui with `walkers`, as proposed, or iced.
2. **The program's name.**  It is not a daemon, so it takes no `d`.
   Proposed: `aprsmap`.
3. **What the User-Agent says.**  The policy asks for the program's
   name and version and a way to reach its authors.  Proposed: the
   program's name and version and the address of the project's
   repository, with no person's name or e-mail in it.
4. **Whether it is in this workspace.**  Proposed: yes, as a crate of
   its own that depends on `aprsd/client` and on no other program, and
   that `cargo build --workspace` on a machine with no display still
   compiles.
5. **The first version's extent.**  The map with stations and tracks,
   the station list, messages both ways, the packet window, and making
   and moving objects and the station itself on the map.  Weather
   displays and drawing-style choices come after.  Proposed was to
   leave objects and the station's position for later.

## Tests

What the window shows is computed from the stream by functions that
take events and return what to draw: the markers with their symbols and
positions, the track of a station, the rows of the list in their order,
the conversations.  Those are tested without a window, with the events
written out and the results asserted exactly.  The tile cache is tested
against a tile server run by the test: a tile fetched once is not
fetched again before it expires, and is shown with the server gone.
One live test in `interop` runs the program's client code against a
real aprsd and asserts what it would draw after another station
beacons.  Drawing itself is tried by hand.
