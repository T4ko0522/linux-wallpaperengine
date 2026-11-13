"""Compile current C++ Particle definition parsing with empty properties.

This uses the same unmodified parseParticle body and definition helpers as
the wrapper oracle. The runner embeds each definition as an inline object
and serializes the real C++ definition structs. MaterialParser::load only
records its argument. No assets are loaded, and GL and JS are not started.

Run from the repository root. Use --write-expected to refresh the snapshot.
"""

import argparse
import hashlib
import json
import pathlib
import resource
import signal
import subprocess

OUT = pathlib.Path(".cache/rewrite/p3-particle-definition")
FIXTURES = pathlib.Path(__file__).parent
DATA = pathlib.Path("src/WallpaperEngine/Data")


def generate():
    source = (DATA / "Parsers/ObjectParser.cpp").read_text()
    particle = source[source.index("ParticleUniquePtr ObjectParser::parseParticle ("):]
    print(f"ObjectParser Particle SHA256: {hashlib.sha256(particle.encode()).hexdigest()}", flush=True)
    (OUT / "oracle-parser.inc").write_text(particle)

    # DynamicValue itself does not use the scripting runtime header.
    dynamic = (DATA / "Model/DynamicValue.cpp").read_text()
    include = '#include "WallpaperEngine/Scripting/ScriptEngine.h"\n'
    if dynamic.count(include) != 1:
        raise ValueError("DynamicValue scripting include changed")
    dynamic_cpp = OUT / "oracle-dynamic.cpp"
    dynamic_cpp.write_text(dynamic.replace(include, ""))

    subprocess.run(
        [
            "c++", "-std=c++20", "-Isrc", "-Isrc/External/json/include",
            "-Isrc/WallpaperEngine/Data/Model", "-I" + str(OUT),
            FIXTURES / "oracle.cpp", dynamic_cpp,
            DATA / "Parsers/DynamicValueParser.cpp", DATA / "Parsers/UserSettingParser.cpp",
            DATA / "JSON.cpp", DATA / "Builders/ColorBuilder.cpp",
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
        raise ValueError(f"{case['name']}: expected parsed particle definition: {diagnostics}")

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
            path, index = source
            authored = json.loads(pathlib.Path(path).read_text())["objects"][index]["particle"]
            if authored != case["input"]:
                raise ValueError(f"Particle definition fixture changed: {path} objects[{index}]")
    results, diagnostics = zip(*(run_case(case) for case in cases))
    write_results(OUT / "oracle.json", results)
    write_results(OUT / "oracle-diagnostics.json", diagnostics)

    expected = FIXTURES / "expected.json"
    if args.write_expected:
        write_results(expected, results)
    elif json.loads(expected.read_text()) != list(results):
        raise ValueError("C++ Particle definition output differs from expected.json")
    print(f"{len(results)} Particle definition metadata comparisons")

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
