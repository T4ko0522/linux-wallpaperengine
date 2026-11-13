# Read-only x86_64 Fontconfig 2.17.1 diagnostic. Offsets verified against fcint.h
# and the installed FcConfigDestroy / FcPatternObjectInsertElt disassembly.
# No inferior function calls or explicit changes to observed data/refcounts.
# GDB software breakpoints temporarily modify code. Detach before LSan starts,
# because leak checking under ptrace is unsupported.
set pagination off
set confirm off
set breakpoint pending on
set disable-randomization off
set debuginfod enabled off
set print thread-events off
break __lsan::DoLeakCheck()
run
python
import gdb, json, struct
inf = gdb.selected_inferior()
def read(addr, fmt):
    return struct.unpack(fmt, bytes(inf.read_memory(addr, struct.calcsize(fmt))))[0]
def ptr(addr): return read(addr, '<Q')
def integer(addr): return read(addr, '<i')
root = int(gdb.parse_and_eval('&_fcConfig'))
config = ptr(root)
result = {'pid': inf.pid, 'root_address': hex(root), 'config': hex(config),
          'config_ref': integer(config + 124), 'sets': []}
for name, offset in [('acceptPatterns', 80), ('rejectPatterns', 88)]:
    fontset = ptr(config + offset)
    count = integer(fontset)
    assert 0 <= count < 10000
    fonts = ptr(fontset + 8)
    assert not (fonts & 1), 'Encoded fontset not supported by this probe'
    entry = {'name': name, 'fontset': hex(fontset), 'count': count, 'patterns': []}
    for index in range(count):
        pattern = ptr(fonts + index * 8)
        num, size = integer(pattern), integer(pattern + 4)
        assert 0 <= num <= size < 10000
        elts_offset = read(pattern + 8, '<q')
        elts = pattern + elts_offset
        values = []
        for i in range(num):
            element = elts + i * 16
            value = ptr(element + 8)
            assert not (value & 1), 'Encoded value not supported by this probe'
            while value:
                values.append({'address': hex(value), 'size': 32,
                               'type': integer(value + 8), 'object': integer(element)})
                value = ptr(value)
                assert not (value & 1)
                assert len(values) < 10000
        entry['patterns'].append({'pattern': hex(pattern), 'ref': integer(pattern + 16),
                                  'num': num, 'capacity': size, 'elts_offset': elts_offset,
                                  'elts': hex(elts), 'elts_bytes': size * 16, 'values': values})
    result['sets'].append(entry)
gdb.write('FONTCONFIG_OWNER_SNAPSHOT ' + json.dumps(result) + '\n')
end
detach
quit
