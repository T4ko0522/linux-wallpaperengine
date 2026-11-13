"""Compile current C++ Effect parsing with a recording material loader.

The real Effect parser sees empty Project properties. MaterialParser::load
records its filename argument without opening an asset. This checks metadata
and references only. No GL or JS runtime is started.

Run from the repository root. Use --write-expected to refresh the snapshot.
"""

import argparse
import hashlib
import json
import pathlib
import resource
import signal
import subprocess

OUT = pathlib.Path(".cache/rewrite/p3-effect-input")
FIXTURES = pathlib.Path(__file__).parent
DATA = pathlib.Path("src/WallpaperEngine/Data")


def generate():
    effect = (DATA / "Parsers/EffectParser.cpp").read_text()
    effect = effect[effect.index("EffectUniquePtr EffectParser::parse ("):]
    print(f"EffectParser metadata SHA256: {hashlib.sha256(effect.encode()).hexdigest()}", flush=True)
    (OUT / "oracle-parser.inc").write_text(effect)

    subprocess.run(
        [
            "c++", "-std=c++20", "-Isrc", "-Isrc/External/json/include",
            "-I" + str(OUT), FIXTURES / "oracle.cpp",
            "src/WallpaperEngine/Logging/Log.cpp", "-o", OUT / "oracle",
        ],
        check=True,
    )


def run_case(case):
    if reason := case.get("native_skip"):
        return None, {"name": case["name"], "skipped": reason}

    result = subprocess.run(
        [OUT / "oracle"],
        input=json.dumps(case["input"], allow_nan=False),
        text=True,
        capture_output=True,
        timeout=5,
    )
    diagnostics = {
        "name": case["name"], "returncode": result.returncode, "stderr": result.stderr,
    }
    if diagnostic := case.get("native_abort"):
        if result.returncode != -signal.SIGABRT or diagnostic not in result.stderr:
            raise ValueError(f"{case['name']}: unexpected abort result: {diagnostics}")
        return "rejected", diagnostics

    result.check_returncode()
    observed = json.loads(result.stdout)
    if message := case.get("native_error"):
        if observed != "rejected" or message not in result.stderr:
            raise ValueError(f"{case['name']}: unexpected rejection: {diagnostics}")
    elif not isinstance(observed, dict):
        raise ValueError(f"{case['name']}: expected parsed effect: {diagnostics}")

    for path, expected_value in case.get("native_fields", []):
        value = observed
        for key in path:
            value = value[key]
        if value != expected_value:
            raise ValueError(
                f"{case['name']}: {path} was {value!r}, expected {expected_value!r}"
            )
    return observed, diagnostics


def write_results(path, results):
    path.write_text("[\n" + ",\n".join("  " + json.dumps(result) for result in results) + "\n]\n")


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--write-expected", action="store_true")
    args = cli.parse_args()
    OUT.mkdir(parents=True, exist_ok=True)
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    generate()

    cases = json.loads((FIXTURES / "cases.json").read_text())
    for case in cases:
        if source := case.get("source"):
            if json.loads(pathlib.Path(source).read_text()) != case["input"]:
                raise ValueError(f"Effect fixture changed: {source}")
    results, diagnostics = zip(*(run_case(case) for case in cases))
    write_results(OUT / "oracle.json", results)
    write_results(OUT / "oracle-diagnostics.json", diagnostics)

    expected = FIXTURES / "expected.json"
    if args.write_expected:
        write_results(expected, results)
    elif json.loads(expected.read_text()) != list(results):
        raise ValueError("C++ Effect output differs from expected.json")
    print(f"{len(results)} Effect metadata comparisons")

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
