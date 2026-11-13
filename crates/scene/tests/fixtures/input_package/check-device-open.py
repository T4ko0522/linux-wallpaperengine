#!/usr/bin/env python3
"""Opt-in Linux syscall boundary check; requires strace, not a runtime dependency.
Usage: python3 check-device-open.py TEST_BINARY TRACE_OUTPUT
"""
import pathlib
import subprocess
import sys
trace = pathlib.Path(sys.argv[2])
subprocess.run(['strace', '-f', '-yy', '-e', 'trace=openat,openat2', '-o', str(trace), sys.argv[1], '--exact', 'nonregular_device_is_rejected_before_read_open'], check=True)
lines = [line for line in trace.read_text().splitlines() if '/dev/null' in line or ('</dev>' in line and '"null"' in line)]
assert lines, 'device boundary was not exercised'
assert all('O_PATH' in line for line in lines), '\n'.join(lines)
print('PASS: device resolution used O_PATH only; no device read-open occurred')
