"""Compare real native model/puppet loading across temporary directory/PKG roots.

The fixture runs Project, Scene and Image parsing and calls production
Planning::loadImagePuppet directly, linked with the native PuppetParser.
The projection matches the standalone MDL oracle's mesh, bones and clips.
The digest carried with the mesh is checked against the fixture's raw bytes.
It does not run render planning, property binding or skinning.

Run from the repository root. Use --write-expected to refresh the snapshot.
"""

import argparse
import hashlib
import importlib.util
import json
import pathlib
import subprocess
import sys
import tempfile

OUT = pathlib.Path(".cache/rewrite/p3-puppet-assets")
FIXTURES = pathlib.Path(__file__).parent

sys.dont_write_bytecode = True
RESOLVER = FIXTURES.parent / "input_resolver/oracle.py"
resolver_spec = importlib.util.spec_from_file_location("resolver_oracle", RESOLVER)
resolver = importlib.util.module_from_spec(resolver_spec)
resolver_spec.loader.exec_module(resolver)
SRC = resolver.SRC
sources = resolver.sources_oracle


def generate(out):
    texture_source = (SRC / "Data/Parsers/TextureParser.cpp").read_text()
    start = texture_source.index("TextureMap TextureParser::parseTextureMap")
    texture_map = texture_source[start:texture_source.index("\nTextureFormat TextureParser::parseTextureFormat", start)]
    (out / "oracle-texture-map.inc").write_text(texture_map)
    print(f"TextureParser texture map SHA256: {hashlib.sha256(texture_map.encode()).hexdigest()}", flush=True)

    dynamic = (SRC / "Data/Model/DynamicValue.cpp").read_text()
    include = '#include "WallpaperEngine/Scripting/ScriptEngine.h"\n'
    if dynamic.count(include) != 1:
        raise ValueError("DynamicValue scripting include changed")
    dynamic_cpp = out / "oracle-dynamic.cpp"
    dynamic_cpp.write_text(dynamic.replace(include, ""))
    print(f"DynamicValue source SHA256: {hashlib.sha256(dynamic.encode()).hexdigest()}", flush=True)

    native = sources.NATIVE + resolver.PARSERS + [
        "Render/Planning/ImagePlan.cpp", "Data/Parsers/PuppetParser.cpp",
        "Render/Evaluation/FrameExchange.cpp",
    ]
    for name in native:
        print(f"{name} SHA256: {hashlib.sha256((SRC / name).read_bytes()).hexdigest()}", flush=True)
    subprocess.run(
        [
            "c++", "-std=c++20", "-Isrc", "-Isrc/External/json/include",
            "-Isrc/WallpaperEngine/Data/Model", "-I" + str(out),
            FIXTURES / "oracle.cpp", dynamic_cpp, *(SRC / name for name in native),
            "-lavutil", "-o", out / "oracle",
        ],
        check=True,
    )


def expected_digest(case, reference):
    for mount in ("project", "scene_pkg", "gifscene_pkg", "common"):
        spec = case.get(mount, {})
        files = spec["directory"] if "directory" in spec else dict(spec.get("package", []))
        if reference in files:
            return hashlib.sha256(resolver.file_content(files[reference])).hexdigest()
    if reference in case.get("caller", {}):
        return hashlib.sha256(resolver.file_content(case["caller"][reference])).hexdigest()
    raise ValueError(f"{case['name']}: no fixture bytes for {reference!r}")


def run_case(case, out):
    with tempfile.TemporaryDirectory(prefix="lwe-puppet-assets-") as temp:
        project, common, caller = resolver.build_tree(pathlib.Path(temp), case)
        result = subprocess.run(
            [(out / "oracle").resolve(), project, common, case["scene_name"]],
            text=True,
            capture_output=True,
            cwd=caller,
            timeout=5,
            check=True,
        )
    observed = json.loads(result.stdout)
    for model in observed["models"]:
        digest = model.pop("source_digest")
        expected = expected_digest(case, model["puppet_reference"]) if model["mesh"] is not None else None
        if digest != expected:
            raise ValueError(f"{case['name']}: puppet source digest {digest!r} != {expected!r}")
    if message := case.get("native_log"):
        if message not in result.stderr:
            raise ValueError(f"{case['name']}: expected log message {message!r}: {result.stderr!r}")
    for path, expected in case.get("native_fields", []):
        value = observed
        for key in path:
            value = value[key]
        if value != expected:
            raise ValueError(f"{case['name']}: {path}: {value!r} != {expected!r}")
    return observed, {"name": case["name"], "stderr": result.stderr}


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--write-expected", action="store_true")
    cli.add_argument("--out", type=pathlib.Path, default=OUT, help="directory for generated files")
    args = cli.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    generate(args.out)

    cases = json.loads((FIXTURES / "cases.json").read_text())
    for case in cases:
        if source := case.get("source"):
            for relative, value in case["project"]["directory"].items():
                if isinstance(value, dict) and value.get("fixture_bytes") == f"{source}/{relative}":
                    continue
                if json.loads((pathlib.Path(source) / relative).read_text()) != value:
                    raise ValueError(f"Puppet fixture changed: {source}/{relative}")
    values, diagnostics = zip(*(run_case(case, args.out) for case in cases))
    sources.write_results(args.out / "oracle.json", values)
    sources.write_results(args.out / "oracle-diagnostics.json", diagnostics)
    expected = FIXTURES / "expected.json"
    if args.write_expected:
        sources.write_results(expected, values)
    elif json.loads(expected.read_text()) != list(values):
        raise ValueError("C++ puppet graph differs from expected.json")
    print(f"{len(values)} puppet asset comparisons")

    differences = json.loads((FIXTURES / "differences.json").read_text())
    values, diagnostics = zip(*(run_case(case, args.out) for case in differences))
    sources.write_results(args.out / "oracle-differences.json", values)
    sources.write_results(args.out / "oracle-difference-diagnostics.json", diagnostics)
    print(f"{len(values)} separate native fallback observations")


if __name__ == "__main__":
    main()
