"""Compare native CPU transform composition with synthetic evaluated locals.

The production CObject local/resolve transforms and rotation function are
compiled unchanged. Real Object types and DynamicValue hold the provided
locals. A small lookup stand-in supplies object ids and disables external
evaluation so the oracle observes the intrinsic native transform. No scene
render, property binding or scripts run here. Visibility is each object's
own value.

Run from the repository root. Use --write-expected to refresh the snapshot.
"""

import argparse
import hashlib
import json
import pathlib
import subprocess

OUT = pathlib.Path(".cache/rewrite/p3-hierarchy-evaluation")
FIXTURES = pathlib.Path(__file__).parent
SRC = pathlib.Path("src/WallpaperEngine")


def extract(source, start, end):
    begin = source.index(start)
    return source[begin:source.index(end, begin)]


def generate(out):
    source = (SRC / "Render/CObject.cpp").read_text()
    rotation = extract(source, "glm::vec2 rotateVec2 (", "\n} // namespace")
    transform = extract(
        source, "CObject::ResolvedTransform CObject::localTransform (", "\nvoid CObject::setup",
    )
    for name, contents in (("rotateVec2", rotation), ("CObject transforms", transform)):
        print(f"{name} SHA256: {hashlib.sha256(contents.encode()).hexdigest()}", flush=True)
    (out / "oracle-transform.inc").write_text("namespace {\n" + rotation + "\n}\n\n" + transform)

    dynamic_path = SRC / "Data/Model/DynamicValue.cpp"
    dynamic = dynamic_path.read_text()
    include = '#include "WallpaperEngine/Scripting/ScriptEngine.h"\n'
    if dynamic.count(include) != 1:
        raise ValueError("DynamicValue scripting include changed")
    dynamic_cpp = out / "oracle-dynamic.cpp"
    dynamic_cpp.write_text(dynamic.replace(include, ""))

    for path in (SRC / "Render/CObject.cpp", SRC / "Data/Model/Object.h", dynamic_path):
        print(f"{path} SHA256: {hashlib.sha256(path.read_bytes()).hexdigest()}", flush=True)
    subprocess.run(
        [
            "c++", "-std=c++20", "-Isrc", "-Isrc/External/json/include",
            "-Isrc/WallpaperEngine/Data/Model", "-I" + str(out),
            FIXTURES / "oracle.cpp", dynamic_cpp, SRC / "Logging/Log.cpp",
            "-o", out / "oracle",
        ],
        check=True,
    )


def verify_authored(case):
    if source := case.get("source"):
        authored = json.loads(pathlib.Path(source).read_text())["objects"]
        if authored != case["authored_objects"]:
            raise ValueError(f"Scene fixture objects changed: {source}")
        # This fixture uses only literal Vec3 strings for its transforms.
        def vector(data, field, default):
            return [float(part) for part in data[field].split()] if field in data else default

        projected = [
            {
                "id": data["id"],
                "kind": "text" if "text" in data else "base",
                "parent": data.get("parent"),
                "origin": vector(data, "origin", [0, 0, 0]),
                "scale": vector(data, "scale", [1, 1, 1]),
                "angle": vector(data, "angles", [0, 0, 0])[2],
                "visible": data.get("visible", True),
            }
            for data in authored
        ]
        if case["objects"] != projected:
            raise ValueError(f"Scene fixture transform projection changed: {source}")


def run_case(case, out):
    result = subprocess.run(
        [out / "oracle"], input=json.dumps(case, allow_nan=False),
        text=True, capture_output=True, timeout=5, check=True,
    )
    observed = json.loads(result.stdout)
    if message := case.get("native_log"):
        if message not in result.stderr:
            raise ValueError(f"{case['name']}: expected diagnostic {message!r}")
    for path, expected in case.get("native_fields", []):
        value = observed
        for key in path:
            value = value[key]
        if value != expected:
            raise ValueError(f"{case['name']}: {path}: {value!r} != {expected!r}")
    return observed, {"name": case["name"], "stderr": result.stderr}


def write_results(path, values):
    path.write_text("[\n" + ",\n".join("  " + json.dumps(value) for value in values) + "\n]\n")


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--write-expected", action="store_true")
    cli.add_argument("--out", type=pathlib.Path, default=OUT, help="directory for generated files")
    args = cli.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    generate(args.out)

    cases = json.loads((FIXTURES / "cases.json").read_text())
    for case in cases:
        verify_authored(case)
    values, diagnostics = zip(*(run_case(case, args.out) for case in cases))
    write_results(args.out / "oracle.json", values)
    write_results(args.out / "oracle-diagnostics.json", diagnostics)
    expected = FIXTURES / "expected.json"
    if args.write_expected:
        write_results(expected, values)
    elif json.loads(expected.read_text()) != list(values):
        raise ValueError("C++ hierarchy output differs from expected.json")
    print(f"{len(values)} transform cases, {sum(len(value) for value in values)} snapshots")

    differences = json.loads((FIXTURES / "differences.json").read_text())
    values, diagnostics = zip(*(run_case(case, args.out) for case in differences))
    write_results(args.out / "oracle-differences.json", values)
    write_results(args.out / "oracle-difference-diagnostics.json", diagnostics)
    print(f"{len(values)} separate native lookup boundary observations")


if __name__ == "__main__":
    main()
