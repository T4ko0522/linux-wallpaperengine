"""Compile the current C++ Image metadata parser with recording load stubs.

The harness uses real Image/Effect/Model structs, empty Project properties,
and the real setting, color, texture-map and shader constant parsers.
It opens no assets and starts no GL or JS. Stub results cannot validate
the referenced model, material, texture, or effect. The Image body is called
directly; Object kind dispatch is covered separately by input_object.

Run from the repository root. Use --write-expected to refresh the snapshot.
"""

import argparse
import hashlib
import json
import pathlib
import resource
import signal
import subprocess

OUT = pathlib.Path(".cache/rewrite/p3-image-input")
FIXTURES = pathlib.Path(__file__).parent
DATA = pathlib.Path("src/WallpaperEngine/Data")


def extract(source, start, end):
    return source[source.index(start):source.index(end, source.index(start))]


def generate():
    image = extract(
        (DATA / "Parsers/ObjectParser.cpp").read_text(),
        "namespace {\nstd::vector<ImageEffectUniquePtr> importImageEffects",
        "\nParticleUniquePtr ObjectParser::parseParticle",
    )
    texture_map = extract(
        (DATA / "Parsers/TextureParser.cpp").read_text(),
        "TextureMap TextureParser::parseTextureMap",
        "\nTextureFormat TextureParser::parseTextureFormat",
    )
    constants = DATA / "Parsers/ShaderConstantParser.cpp"
    for name, source in (
        ("ObjectParser Image/effect/animation", image.encode()),
        ("TextureParser texture map", texture_map.encode()),
        ("ShaderConstantParser", constants.read_bytes()),
    ):
        print(f"{name} SHA256: {hashlib.sha256(source).hexdigest()}", flush=True)

    (OUT / "oracle-parser.inc").write_text(image + "\n" + texture_map)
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
            FIXTURES / "oracle.cpp", dynamic_cpp, constants,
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
            "stub_pass_count": case.get("stub_pass_count", 0),
            "input": case["input"],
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
    return json.loads(result.stdout), diagnostics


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
    metadata = []
    material = []
    diagnostics = []
    for case in cases:
        if source := case.get("source"):
            path, index = source
            actual = json.loads(pathlib.Path(path).read_text())["objects"][index]
            if actual != case["input"]:
                raise ValueError(f"ABI fixture changed: {path} objects[{index}]")
        result, diagnostic = run_case(case)
        if not isinstance(result, dict):
            raise ValueError(f"{case['name']}: expected parsed Image: {diagnostic}")
        # Explicit per-fixture assertions exercise no pass, omitted instance,
        # first-pass inserts, preservation of existing slots and pass 1 isolation.
        if result["stub_material_passes"] != case.get("stub_material_expected", []):
            raise ValueError(f"{case['name']}: unexpected stub material passes: {result}")
        metadata.append(result["metadata"])
        material.append({"name": case["name"], "passes": result["stub_material_passes"]})
        diagnostics.append(diagnostic)
    write_results(OUT / "oracle.json", metadata)
    write_results(OUT / "oracle-material.json", material)
    write_results(OUT / "oracle-diagnostics.json", diagnostics)

    expected = FIXTURES / "expected.json"
    if args.write_expected:
        write_results(expected, metadata)
    elif json.loads(expected.read_text()) != metadata:
        raise ValueError("C++ Image output differs from expected.json")
    print(f"{len(metadata)} Image metadata comparisons and stub material checks")

    differences = json.loads((FIXTURES / "differences.json").read_text())
    difference_results = []
    difference_diagnostics = []
    for case in differences:
        result, diagnostic = run_case(case)
        if message := case.get("native_error"):
            if result != "rejected" or message not in diagnostic["stderr"]:
                raise ValueError(f"{case['name']}: unexpected rejection: {diagnostic}")
        for path, expected_value in case.get("native_fields", []):
            observed = result["metadata"]
            for key in path:
                observed = observed[key]
            if observed != expected_value:
                raise ValueError(
                    f"{case['name']}: {path} was {observed!r}, expected {expected_value!r}"
                )
        difference_results.append({"name": case["name"], "result": result})
        difference_diagnostics.append(diagnostic)
    write_results(OUT / "oracle-differences.json", difference_results)
    write_results(OUT / "oracle-difference-diagnostics.json", difference_diagnostics)
    skipped = sum("native_skip" in case for case in differences)
    print(f"{len(differences) - skipped} separate native cases, {skipped} Rust-only cases")


if __name__ == "__main__":
    main()
