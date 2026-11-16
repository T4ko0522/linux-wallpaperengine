"""Compile native Scene root and Object metadata parsing against fixture JSON.

The production parseScene and parseObjects bodies are used unchanged. An
AssetLocator::readString stub returns fixture JSON. The Object parser keeps
the production dispatch, common fields and Sound parser. Image, Text and
Particle payload calls are replaced with kind traces. This oracle does not
check visual payloads, asset lookup, GL, JS or object hierarchy evaluation.

Run from the repository root. Use --write-expected to refresh the snapshot.
"""

import argparse
import hashlib
import json
import pathlib
import resource
import signal
import subprocess

OUT = pathlib.Path(".cache/rewrite/p3-scene-input")
FIXTURES = pathlib.Path(__file__).parent
DATA = pathlib.Path("src/WallpaperEngine/Data")


def extract(source, start, end):
    return source[source.index(start):source.index(end, source.index(start))]


def replace_one(source, old, new):
    if source.count(old) != 1:
        raise ValueError(f"Expected one C++ match for {old!r}")
    return source.replace(old, new, 1)


def generate():
    wallpaper = (DATA / "Parsers/WallpaperParser.cpp").read_text()
    scene = extract(wallpaper, "SceneUniquePtr WallpaperParser::parseScene (", "\nVideoUniquePtr")
    objects = wallpaper[wallpaper.index("ObjectList WallpaperParser::parseObjects ("):]
    object_source = (DATA / "Parsers/ObjectParser.cpp").read_text()
    native = extract(object_source, "ObjectUniquePtr ObjectParser::parse (", "\nTextUniquePtr")
    for name, source in (
        ("WallpaperParser scene", scene),
        ("WallpaperParser objects", objects),
        ("ObjectParser common/dispatch/sound", native),
    ):
        print(f"{name} SHA256: {hashlib.sha256(source.encode()).hexdigest()}", flush=True)

    body = native
    for call, kind in (
        ("parseImage (it, project, std::move (basedata), *imageIt, model, importedEffects)", "image"),
        ("parseParticle (it, project, std::move (basedata), ancestors, childDefinitions)", "particle"),
        ("parseText (it, project, std::move (basedata))", "text"),
    ):
        body = replace_one(
            body,
            f"return {call};",
            f'objectKinds.push_back ("{kind}");\n\treturn std::make_unique<Object> (std::move (basedata));',
        )
    for branch, kind in (
        ("return parseSound (", "sound"),
        ('sLog.error ("Light objects', "light"),
        ('sLog.error ("VolumeLight objects', "shape"),
        ('if (!it.optional ("solid"', "base"),
    ):
        body = replace_one(body, branch, f'objectKinds.push_back ("{kind}");\n\t{branch}')
    (OUT / "oracle-parser.inc").write_text("\n".join((scene, objects, body)))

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
        raise ValueError(f"{case['name']}: expected parsed scene: {diagnostics}")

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
                raise ValueError(f"Scene fixture changed: {source}")
    results, diagnostics = zip(*(run_case(case) for case in cases))
    write_results(OUT / "oracle.json", results)
    write_results(OUT / "oracle-diagnostics.json", diagnostics)

    expected = FIXTURES / "expected.json"
    if args.write_expected:
        write_results(expected, results)
    elif json.loads(expected.read_text()) != list(results):
        raise ValueError("C++ Scene output differs from expected.json")
    print(f"{len(results)} Scene root metadata comparisons")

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
