"""Compare the native optional .tex-json projection against fixture JSON.

The full current parseSpritesheetMetadata body operates on a real Texture
header. Its loader receives fixture bytes and checks the requested suffix.
The result captures all four spritesheet fields or null when the sentinel
values are preserved. The harness does not decode a texture or apply the
result in a renderer.

Run from the repository root. Use --write-expected to refresh the snapshot.
"""

import argparse
import hashlib
import json
import pathlib
import subprocess

OUT = pathlib.Path(".cache/rewrite/p3-tex-metadata")
FIXTURES = pathlib.Path(__file__).parent
PARSER = pathlib.Path("src/WallpaperEngine/Data/Parsers/TextureParser.cpp")
ABI = pathlib.Path("tests/abi/scene_plan_particle_bloom.cpp")
ABI_TEX = pathlib.Path("tests/rewrite/fixtures/authored-size/materials/rectangle.tex")


def generate():
    texture = PARSER.read_text()
    metadata = texture[texture.index("void TextureParser::parseSpritesheetMetadata ("):]
    print(f"TextureParser metadata SHA256: {hashlib.sha256(metadata.encode()).hexdigest()}", flush=True)
    (OUT / "oracle-parser.inc").write_text(metadata)
    subprocess.run(
        [
            "c++", "-std=c++20", "-Isrc", "-Isrc/External/json/include",
            "-I" + str(OUT), FIXTURES / "oracle.cpp", "-o", OUT / "oracle",
        ],
        check=True,
    )


def check_abi_case(case):
    source = ABI.read_text()
    authored = '{ { "spritesheetsequences", json::array ({ { { "frames", 2 }, { "width", 4 }, { "height", 4 } } }) } }'
    if source.count(authored) != 1 or case["input"] != {
        "spritesheetsequences": [{"frames": 2, "width": 4, "height": 4}]
    }:
        raise ValueError("ABI-generated metadata fixture changed")
    # Read the real TEXV0005/TEXI0001 width and height, as supplied to the callback.
    header = ABI_TEX.read_bytes()[:42]
    if header[:18] != b"TEXV0005\x00TEXI0001\x00":
        raise ValueError("ABI texture header changed")
    width = int.from_bytes(header[34:38], "little")
    height = int.from_bytes(header[38:42], "little")
    if (width, height) != (case["texture_width"], case["texture_height"]):
        raise ValueError("ABI texture dimensions changed")


def run_case(case):
    if reason := case.get("native_skip"):
        return None, {"name": case["name"], "skipped": reason}

    payload = case.get("raw_json")
    if payload is None:
        payload = json.dumps(case["input"], allow_nan=False)
    result = subprocess.run(
        [OUT / "oracle", str(case["texture_width"]), str(case["texture_height"])],
        input=payload,
        text=True,
        capture_output=True,
        timeout=5,
    )
    result.check_returncode()
    observed = json.loads(result.stdout)
    if "native_expected" in case and observed != case["native_expected"]:
        raise ValueError(f"{case['name']}: unexpected native result: {observed!r}")
    return observed, {"name": case["name"], "returncode": result.returncode, "stderr": result.stderr}


def write_results(path, results):
    path.write_text("[\n" + ",\n".join("  " + json.dumps(result) for result in results) + "\n]\n")


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--write-expected", action="store_true")
    args = cli.parse_args()
    OUT.mkdir(parents=True, exist_ok=True)
    generate()

    cases = json.loads((FIXTURES / "cases.json").read_text())
    for case in cases:
        if case.get("abi_generated"):
            check_abi_case(case)
    results, diagnostics = zip(*(run_case(case) for case in cases))
    write_results(OUT / "oracle.json", results)
    write_results(OUT / "oracle-diagnostics.json", diagnostics)
    expected = FIXTURES / "expected.json"
    if args.write_expected:
        write_results(expected, results)
    elif json.loads(expected.read_text()) != list(results):
        raise ValueError("C++ tex metadata output differs from expected.json")
    print(f"{len(results)} tex metadata projection comparisons")

    differences = json.loads((FIXTURES / "differences.json").read_text())
    difference_results, difference_diagnostics = zip(*(run_case(case) for case in differences))
    write_results(OUT / "oracle-differences.json", [
        {"name": case["name"], "result": result}
        for case, result in zip(differences, difference_results)
    ])
    write_results(OUT / "oracle-difference-diagnostics.json", difference_diagnostics)
    skipped = sum("native_skip" in case for case in differences)
    print(f"{len(differences) - skipped} separate native cases, {skipped} Rust-only cases")


if __name__ == "__main__":
    main()
