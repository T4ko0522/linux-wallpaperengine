"""Compile the current C++ Particle parser with recording asset stubs.

The unmodified parseParticle body and all its definition helpers run against
empty Project properties. AssetLocator::readString returns fixture JSON and
MaterialParser::load records its filename. No GL or JS runtime is started.
The snapshot covers wrapper fields only. It does not cover Object dispatch,
the authored inline JSON tree, definition fields, or asset validity.

Run from the repository root. Use --write-expected to refresh the snapshot.
"""

import argparse
import hashlib
import json
import pathlib
import resource
import signal
import subprocess

OUT = pathlib.Path(".cache/rewrite/p3-particle-input")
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
        input=json.dumps({
            "input": case["input"],
            "reference_definition": case.get("reference_definition", {}),
            "fail_reference": case.get("fail_reference", False),
        }, allow_nan=False),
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
        raise ValueError(f"{case['name']}: expected parsed particle wrapper: {diagnostics}")

    if isinstance(observed, dict):
        for key in ("particle_reads", "material_loads"):
            if observed[key] != case.get(key, []):
                raise ValueError(f"{case['name']}: unexpected stub calls: {observed[key]}")
            diagnostics[key] = observed[key]
        if message := case.get("native_log"):
            if message not in result.stderr:
                raise ValueError(f"{case['name']}: expected native diagnostic {message!r}")
        observed = observed["metadata"]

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
            if json.loads(pathlib.Path(path).read_text())["objects"][index] != case["input"]:
                raise ValueError(f"Particle fixture changed: {path} objects[{index}]")
    results, diagnostics = zip(*(run_case(case) for case in cases))
    write_results(OUT / "oracle.json", results)
    write_results(OUT / "oracle-diagnostics.json", diagnostics)

    expected = FIXTURES / "expected.json"
    if args.write_expected:
        write_results(expected, results)
    elif json.loads(expected.read_text()) != list(results):
        raise ValueError("C++ Particle wrapper output differs from expected.json")
    print(f"{len(results)} Particle wrapper metadata comparisons")

    differences = json.loads((FIXTURES / "differences.json").read_text())
    difference_results, difference_diagnostics = zip(*(run_case(case) for case in differences))
    write_results(OUT / "oracle-differences.json", [
        {"name": case["name"], "result": result}
        for case, result in zip(differences, difference_results)
    ])
    write_results(OUT / "oracle-difference-diagnostics.json", difference_diagnostics)
    skipped = sum("native_skip" in case for case in differences)
    print(f"{len(differences) - skipped} separate native differences, {skipped} Rust-only cases")

    boundary_cases = json.loads((FIXTURES / "native_boundaries.json").read_text())
    boundary_results, boundary_diagnostics = zip(*(run_case(case) for case in boundary_cases))
    write_results(OUT / "oracle-boundaries.json", [
        {"name": case["name"], "result": result}
        for case, result in zip(boundary_cases, boundary_results)
    ])
    write_results(OUT / "oracle-boundary-diagnostics.json", boundary_diagnostics)
    print(f"{len(boundary_cases)} native load/definition boundary observations")


if __name__ == "__main__":
    main()
