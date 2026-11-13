"""Observe native Scene references across real directory/PKG sources.

The oracle links native Project/Wallpaper/Object/Model/Material/Effect and
source lookup. The Material texture map comes from the production parser;
TEX decode, renderer and script runtime are outside this harness.
The source identity of Effect is paired by index with the authored array
because the native result stores no source filename. Native material texture
mutations are checked separately from the comparable graph.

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

OUT = pathlib.Path(".cache/rewrite/p3-scene-resolver")
FIXTURES = pathlib.Path(__file__).parent
SRC = pathlib.Path("src/WallpaperEngine")

sys.dont_write_bytecode = True
SOURCE_HELPER = FIXTURES.parent / "input_sources/oracle.py"
source_spec = importlib.util.spec_from_file_location("sources_oracle", SOURCE_HELPER)
sources_oracle = importlib.util.module_from_spec(source_spec)
source_spec.loader.exec_module(sources_oracle)

PARSERS = [
    "Data/Parsers/ProjectParser.cpp",
    "Data/Parsers/WallpaperParser.cpp",
    "Data/Parsers/ObjectParser.cpp",
    "Data/Parsers/PropertyParser.cpp",
    "Data/Parsers/ModelParser.cpp",
    "Data/Parsers/MaterialParser.cpp",
    "Data/Parsers/EffectParser.cpp",
    "Data/Parsers/ShaderConstantParser.cpp",
    "Data/Parsers/DynamicValueParser.cpp",
    "Data/Parsers/UserSettingParser.cpp",
    "Data/JSON.cpp",
    "Data/Builders/ColorBuilder.cpp",
]


def generate():
    texture_source = (SRC / "Data/Parsers/TextureParser.cpp").read_text()
    start = texture_source.index("TextureMap TextureParser::parseTextureMap")
    texture_map = texture_source[start:texture_source.index("\nTextureFormat TextureParser::parseTextureFormat", start)]
    (OUT / "oracle-texture-map.inc").write_text(texture_map)
    print(f"TextureParser texture map SHA256: {hashlib.sha256(texture_map.encode()).hexdigest()}", flush=True)

    dynamic = (SRC / "Data/Model/DynamicValue.cpp").read_text()
    include = '#include "WallpaperEngine/Scripting/ScriptEngine.h"\n'
    if dynamic.count(include) != 1:
        raise ValueError("DynamicValue scripting include changed")
    dynamic_cpp = OUT / "oracle-dynamic.cpp"
    dynamic_cpp.write_text(dynamic.replace(include, ""))
    print(f"DynamicValue source SHA256: {hashlib.sha256(dynamic.encode()).hexdigest()}", flush=True)

    native = sources_oracle.NATIVE + PARSERS
    for name in native:
        print(f"{name} SHA256: {hashlib.sha256((SRC / name).read_bytes()).hexdigest()}", flush=True)
    subprocess.run(
        [
            "c++", "-std=c++20", "-Isrc", "-Isrc/External/json/include",
            "-Isrc/WallpaperEngine/Data/Model", "-I" + str(OUT),
            FIXTURES / "oracle.cpp", dynamic_cpp, *(SRC / name for name in native),
            "-o", OUT / "oracle",
        ],
        check=True,
    )


def file_content(value):
    if isinstance(value, str):
        return value.encode()
    if isinstance(value, dict):
        if path := value.get("fixture_bytes"):
            data = pathlib.Path(path).read_bytes()
            print(f"{path} SHA256: {hashlib.sha256(data).hexdigest()}", flush=True)
            return data
        if "bytes_hex" in value:
            return bytes.fromhex(value["bytes_hex"])
    return json.dumps(value, allow_nan=False).encode()


def write_mount(path, spec):
    if "package" in spec:
        entries = spec["package"]
        table = sources_oracle.sized("PKGV0001") + sources_oracle.u32(len(entries))
        payload = bytearray()
        for name, value in entries:
            data = file_content(value)
            table += sources_oracle.sized(name) + sources_oracle.u32(len(payload)) + sources_oracle.u32(len(data))
            payload.extend(data)
        path.write_bytes(table + payload)
    elif spec.get("bad_magic"):
        sources_oracle.write_package(path, [], magic="BAD!")
    else:
        path.mkdir()
        for name, value in spec["directory"].items():
            entry = path / name
            entry.parent.mkdir(parents=True, exist_ok=True)
            if value is None:
                entry.mkdir()
            else:
                entry.write_bytes(file_content(value))


def build_tree(root, case):
    project_spec = case["project"]
    project = root / ("project.pkg" if "package" in project_spec else "project")
    write_mount(project, project_spec)
    for field, filename in (("scene_pkg", "scene.pkg"), ("gifscene_pkg", "gifscene.pkg")):
        if field in case:
            write_mount(project / filename, case[field])
    common_spec = case["common"]
    common = root / ("common.pkg" if "package" in common_spec else "common")
    write_mount(common, common_spec)
    caller = root / "caller"
    write_mount(caller, {"directory": case.get("caller", {})})
    return project, common, caller


def run_case(case):
    with tempfile.TemporaryDirectory(prefix="lwe-resolver-") as temp:
        project, common, caller = build_tree(pathlib.Path(temp), case)
        result = subprocess.run(
            [(OUT / "oracle").resolve(), project, common, case["scene_name"]],
            text=True,
            capture_output=True,
            cwd=caller,
            timeout=5,
            check=True,
        )
    observed = json.loads(result.stdout)
    diagnostics = {"name": case["name"], "stderr": result.stderr}
    if message := case.get("native_error"):
        if observed != "rejected" or message not in result.stderr:
            raise ValueError(f"{case['name']}: unexpected native error: {diagnostics!r}")
        return observed, diagnostics
    if not isinstance(observed, dict):
        raise ValueError(f"{case['name']}: expected a resolved native scene: {diagnostics!r}")

    if message := case.get("native_log"):
        if message not in result.stderr:
            raise ValueError(f"{case['name']}: expected native diagnostic {message!r}")
    if "native_texture_fields" in case:
        if observed["image_material_textures"] != case["native_texture_fields"]:
            raise ValueError(f"{case['name']}: unexpected native image material textures")
        diagnostics["image_material_textures"] = observed["image_material_textures"]
    graph = observed["graph"]
    for path, expected_value in case.get("native_fields", []):
        value = graph
        for key in path:
            value = value[key]
        if value != expected_value:
            raise ValueError(f"{case['name']}: {path}: {value!r} != {expected_value!r}")
    return graph, diagnostics


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--write-expected", action="store_true")
    args = cli.parse_args()
    OUT.mkdir(parents=True, exist_ok=True)
    generate()

    cases = json.loads((FIXTURES / "cases.json").read_text())
    for case in cases:
        if source := case.get("source"):
            for relative, content in case["project"]["directory"].items():
                if isinstance(content, dict) and content.get("fixture_bytes") == f"{source}/{relative}":
                    continue
                if json.loads((pathlib.Path(source) / relative).read_text()) != content:
                    raise ValueError(f"Reference fixture changed: {source}/{relative}")
    values, diagnostics = zip(*(run_case(case) for case in cases))
    sources_oracle.write_results(OUT / "oracle.json", values)
    sources_oracle.write_results(OUT / "oracle-diagnostics.json", diagnostics)
    expected = FIXTURES / "expected.json"
    if args.write_expected:
        sources_oracle.write_results(expected, values)
    elif json.loads(expected.read_text()) != list(values):
        raise ValueError("C++ Scene reference graph differs from expected.json")
    print(f"{len(values)} native reference graph comparisons")

    differences = json.loads((FIXTURES / "differences.json").read_text())
    values, diagnostics = zip(*(run_case(case) for case in differences))
    sources_oracle.write_results(OUT / "oracle-differences.json", values)
    sources_oracle.write_results(OUT / "oracle-difference-diagnostics.json", diagnostics)
    print(f"{len(values)} separate reference boundaries")


if __name__ == "__main__":
    main()
