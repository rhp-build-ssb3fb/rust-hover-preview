"""What a Windows executable imports, printed as the list of DLLs it asks the machine for.

An exe that imports the MSVC runtime needs the VC++ redistributable wherever it runs; one that links
the runtime in does not. This reads the PE import table, prints every DLL name it finds, and exits
non-zero if any of them is that runtime, so a build that quietly went back to importing it is a red
build rather than a surprise on the user's machine.

Nothing here is a Windows API: the file is read as bytes, which is what lets it run in CI and on any
machine with Python on it.
"""

import struct
import sys

#: The DLLs the VC++ redistributable installs, by the name an import table spells them.
MSVC_RUNTIME = (
    "msvcp140",
    "msvcp140_1",
    "msvcp140_2",
    "msvcp140_atomic_wait",
    "msvcp140_codecvt_ids",
    "vcruntime140",
    "vcruntime140_1",
    "concrt140",
)


def _u16(data, at):
    return struct.unpack_from("<H", data, at)[0]


def _u32(data, at):
    return struct.unpack_from("<I", data, at)[0]


def imported_dlls(path):
    """Every DLL the executable at `path` imports, in the order the table holds them."""
    with open(path, "rb") as handle:
        data = handle.read()

    if data[:2] != b"MZ":
        raise SystemExit("%s: not an executable" % path)

    pe = _u32(data, 0x3C)
    if data[pe : pe + 4] != b"PE\0\0":
        raise SystemExit("%s: no PE header" % path)

    coff = pe + 4
    sections = _u16(data, coff + 2)
    optional_size = _u16(data, coff + 16)
    optional = coff + 20
    magic = _u16(data, optional)
    if magic == 0x20B:
        directories = optional + 112
    elif magic == 0x10B:
        directories = optional + 96
    else:
        raise SystemExit("%s: unknown optional header %#x" % (path, magic))

    import_rva = _u32(data, directories + 8)
    if import_rva == 0:
        return []

    table = []
    for index in range(sections):
        header = optional + optional_size + index * 40
        virtual_size = _u32(data, header + 8)
        virtual_address = _u32(data, header + 12)
        raw_size = _u32(data, header + 16)
        raw_at = _u32(data, header + 20)
        table.append((virtual_address, max(virtual_size, raw_size), raw_at))

    def offset(rva):
        for virtual_address, size, raw_at in table:
            if virtual_address <= rva < virtual_address + size:
                return raw_at + (rva - virtual_address)
        raise SystemExit("%s: rva %#x is in no section" % (path, rva))

    def name_at(rva):
        at = offset(rva)
        end = data.index(b"\0", at)
        return data[at:end].decode("ascii", "replace")

    names = []
    at = offset(import_rva)
    while True:
        descriptor = data[at : at + 20]
        if len(descriptor) < 20 or descriptor == b"\0" * 20:
            break
        names.append(name_at(_u32(data, at + 12)))
        at += 20
    return names


def main(paths):
    failed = False
    for path in paths:
        names = imported_dlls(path)
        unique = sorted({name.lower() for name in names})
        print("%s: %d DLLs imported" % (path, len(unique)))
        for name in unique:
            print("    " + name)
        runtime = [name for name in unique if name.split(".")[0] in MSVC_RUNTIME]
        if runtime:
            print("the MSVC runtime is imported: " + ", ".join(runtime))
            failed = True
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
