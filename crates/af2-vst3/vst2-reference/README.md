# VST 2 interface references

AudiForm 2 hosts VST 2 plug-ins through its own Rust bindings
(`src/vst2.rs`, `src/host/vst2.rs`). It uses no part of Steinberg's VST 2
SDK, which Steinberg stopped licensing in 2018.

The interface facts those bindings rely on (the `AEffect` layout, opcode
numbers, flags, event and time records) are the ones published by two
long-standing open-source, clean-room headers, kept here unmodified:

| File | Project | Author | Licence | Source |
| --- | --- | --- | --- | --- |
| `vestige-aeffectx.h` | VeSTige, as kept by LMMS (also used by Ardour and others) | Javier Serrano Polo, 2006 | GPL-2.0-or-later | https://github.com/LMMS/lmms/blob/1641f5f95f710943e2a7c0dbf9eb3456d128ea76/include/aeffectx.h |
| `fst.h` | FST (Free Studio Technologies) | IOhannes m zmölnig, IEM, 2019 | GPL-3.0-or-later | https://git.iem.at/zmoelnig/FST/-/blob/30f49e6fe97cb822eaadcc6e1ae9941d004bff54/fst/fst.h |

Both licences are compatible with AudiForm 2's GPL-3.0-or-later.

These files are **reference only**: nothing compiles them and nothing in
the program includes them. The test `tests/vst2_reference.rs` reads them
and checks that every opcode, flag, category and magic number AudiForm 2
uses has the same value in VeSTige or FST, so each value is traceable to
one of these public clean-room sources. A value found in neither fails
the test.
