"""Compare native CPU skinning against parsed binary MDL fixtures.

This builds production PuppetAnimation.cpp and PuppetParser.cpp directly.
Input times and layer values are already evaluated. No renderer, property
binding, script, GPU upload or asset discovery runs in this harness.

Run from the repository root. Use --write-expected to refresh the snapshot.
"""

import argparse
import hashlib
import importlib.util
import json
import math
import pathlib
import subprocess
import sys

OUT = pathlib.Path(".cache/rewrite/p3-puppet-evaluation")
FIXTURES = pathlib.Path(__file__).parent
SRC = pathlib.Path("src/WallpaperEngine")
NATIVE = [
    SRC / "Render/Objects/PuppetAnimation.cpp",
    SRC / "Render/Objects/PuppetAnimation.h",
    SRC / "Data/Parsers/PuppetParser.cpp",
    SRC / "Data/Model/Puppet.h",
]


def generate():
    for path in NATIVE:
        print(f"{path} SHA256: {hashlib.sha256(path.read_bytes()).hexdigest()}", flush=True)
    subprocess.run(
        [
            "c++", "-std=c++20", "-Isrc", "-Isrc/External/json/include",
            FIXTURES / "oracle.cpp", NATIVE[0], NATIVE[2], "-o", OUT / "oracle",
        ],
        check=True,
    )


def verify_generated_fixtures():
    sys.dont_write_bytecode = True
    spec = importlib.util.spec_from_file_location("puppet_fixture", FIXTURES / "generate.py")
    generator = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(generator)
    for filename, with_rig in (("layered.mdl", True), ("mesh-only.mdl", False)):
        path = FIXTURES / filename
        if path.read_bytes() != generator.fixture(with_rig):
            raise ValueError(f"Generated fixture changed: {path}")


def run_case(case):
    result = subprocess.run(
        [OUT / "oracle"], input=json.dumps(case, allow_nan=False),
        text=True, capture_output=True, timeout=5, check=True,
    )
    observed = json.loads(result.stdout)
    if not isinstance(observed, list):
        raise ValueError(f"{case['name']}: invalid native result")
    for vertex in observed:
        if len(vertex) != 3 or any(not isinstance(x, (int, float)) or not math.isfinite(x) for x in vertex):
            raise ValueError(f"{case['name']}: invalid native vertex: {vertex!r}")
        if vertex[2] != 0:
            raise ValueError(f"{case['name']}: renderer-facing Z coordinate was not flattened")
    return observed


def write_results(path, values):
    path.write_text("[\n" + ",\n".join("  " + json.dumps(value) for value in values) + "\n]\n")


def check_relationships(cases, values):
    def same_positions(left, right):
        return len(left) == len(right) and all(
            math.isclose(a, b, rel_tol=1e-5, abs_tol=1e-5)
            for u, v in zip(left, right, strict=True)
            for a, b in zip(u, v, strict=True)
        )

    by_name = {case["name"]: value for case, value in zip(cases, values, strict=True)}
    for case in cases:
        value = by_name[case["name"]]
        if same := case.get("native_same_as"):
            if not same_positions(value, by_name[same]):
                raise ValueError(f"{case['name']}: expected same positions as {same}")
        if other := case.get("native_differs_from"):
            if same_positions(value, by_name[other]):
                raise ValueError(f"{case['name']}: fixture did not distinguish {other}")
        if "native_positions" in case and value != case["native_positions"]:
            raise ValueError(f"{case['name']}: unexpected known positions {value!r}")


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--write-expected", action="store_true")
    args = cli.parse_args()
    OUT.mkdir(parents=True, exist_ok=True)
    verify_generated_fixtures()
    generate()

    cases = json.loads((FIXTURES / "cases.json").read_text())
    differences = json.loads((FIXTURES / "differences.json").read_text())
    for file in sorted({case["mdl"] for case in cases + differences}):
        print(f"{file} SHA256: {hashlib.sha256(pathlib.Path(file).read_bytes()).hexdigest()}", flush=True)

    values = [run_case(case) for case in cases]
    boundary_values = [run_case(case) for case in differences]
    check_relationships(cases + differences, values + boundary_values)
    write_results(OUT / "oracle.json", values)
    expected = FIXTURES / "expected.json"
    if args.write_expected:
        write_results(expected, values)
    elif json.loads(expected.read_text()) != values:
        raise ValueError("C++ puppet evaluation output differs from expected.json")
    print(f"{len(values)} puppet evaluation cases")

    write_results(OUT / "oracle-differences.json", [
        {"name": case["name"], "positions": value}
        for case, value in zip(differences, boundary_values, strict=True)
    ])
    print(f"{len(boundary_values)} separate native nonfinite-input observations")


if __name__ == "__main__":
    main()
