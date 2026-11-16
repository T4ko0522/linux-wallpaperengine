"""Run the actual C++ SceneAssets/Container lookup with temporary file trees.

The harness links native adapters and the PKG parser. A no-op MediaSource
avoids external services. The process cwd is the fixture's caller directory.
Fixture PKGs use complete tables, even when testing a wrong magic. Unsafe
truncated native PKG reads are outside this comparison.

Run from the repository root. Use --write-expected to refresh the snapshot.
"""

import argparse
import hashlib
import json
import pathlib
import struct
import subprocess
import tempfile

OUT = pathlib.Path(".cache/rewrite/p3-asset-sources")
FIXTURES = pathlib.Path(__file__).parent
SRC = pathlib.Path("src/WallpaperEngine")
NATIVE = [
    "Assets/SceneAssets.cpp",
    "Assets/AssetLocator.cpp",
    "Assets/AssetLoadException.cpp",
    "Data/Parsers/PackageParser.cpp",
    "Data/Utils/BinaryReader.cpp",
    "FileSystem/Container.cpp",
    "FileSystem/Adapters/Directory.cpp",
    "FileSystem/Adapters/Package.cpp",
    "FileSystem/Adapters/Virtual.cpp",
    "FileSystem/Adapters/MediaCover.cpp",
    "Logging/Log.cpp",
    "Media/MediaSource.cpp",
]


def generate():
    generated = OUT.resolve() / "generated"
    subprocess.run(
        ["cmake", f"-DWPENGINE_GENERATED_DIR={generated}",
         "-P", "CMakeModules/EmbedBloomAssets.cmake"],
        check=True,
    )
    for name in NATIVE:
        print(f"{name} SHA256: {hashlib.sha256((SRC / name).read_bytes()).hexdigest()}", flush=True)
    subprocess.run(
        [
            "c++", "-std=c++20", "-Isrc", "-Isrc/External/json/include", f"-I{generated}",
            FIXTURES / "oracle.cpp", *(SRC / name for name in NATIVE),
            "-o", OUT / "oracle",
        ],
        check=True,
    )


def u32(value):
    return struct.pack("<I", value)


def sized(value):
    value = value.encode()
    return u32(len(value)) + value


def write_package(path, entries, magic="PKGV0001"):
    table = sized(magic) + u32(len(entries))
    payload = bytearray()
    for name, content in entries:
        encoded = content.encode()
        table += sized(name) + u32(len(payload)) + u32(len(encoded))
        payload.extend(encoded)
    path.write_bytes(table + payload)


def write_directory(path, files):
    path.mkdir()
    for name, content in files.items():
        entry = path / name
        entry.parent.mkdir(parents=True, exist_ok=True)
        if content is None:
            entry.mkdir()
        else:
            entry.write_text(content)


def write_mount(path, spec):
    if "directory" in spec:
        write_directory(path, spec["directory"])
    elif "package" in spec:
        write_package(path, spec["package"])
    elif spec.get("bad_magic"):
        write_package(path, [], magic="BAD!")
    else:
        raise ValueError(f"Unknown mount fixture: {spec!r}")


def build_tree(root, case):
    project = root / ("project.pkg" if "package" in case["project"] else "project")
    write_mount(project, case["project"])
    for field, name in (("scene_pkg", "scene.pkg"), ("gifscene_pkg", "gifscene.pkg")):
        if field in case:
            write_mount(project / name, case[field])
    common_spec = case.get("common")
    common = root / ("common.pkg" if common_spec and "package" in common_spec else "common")
    if common_spec is not None:
        write_mount(common, common_spec)
    caller = root / "caller"
    write_directory(caller, case.get("caller", {}))
    for link in case.get("links", []):
        # Fixture paths are relative to this isolated tree.
        (root / link[0]).symlink_to(link[1])
    return project, common, caller


def run_case(case):
    with tempfile.TemporaryDirectory(prefix="lwe-sources-") as temp:
        project, common, caller = build_tree(pathlib.Path(temp), case)
        result = subprocess.run(
            [(OUT / "oracle").resolve(), project, common],
            input=json.dumps(case["queries"], allow_nan=False),
            text=True,
            capture_output=True,
            cwd=caller,
            timeout=5,
            check=True,
        )
        observed = json.loads(result.stdout)
        if isinstance(observed, dict):
            error = observed["mount_error"]
            if "Cannot find a valid assets folder" in error:
                return "common mount failed"
            raise ValueError(f"{case['name']}: unexpected mount error: {error}")
        results = []
        for item in observed:
            if not isinstance(item, dict):
                results.append(item)
                continue
            error = item["read_error"]
            if "Cannot find requested file in any of the mountpoints" in error:
                results.append(None)
            elif "Cannot find file" in error or "cannot make canonical path" in error:
                results.append("selected source could not open")
            elif "Media source does not have a valid URL" in error:
                results.append("unavailable media")
            else:
                raise ValueError(f"{case['name']}: unexpected read error: {error}")
        return results


def write_results(path, results):
    path.write_text("[\n" + ",\n".join("  " + json.dumps(result) for result in results) + "\n]\n")


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--write-expected", action="store_true")
    args = cli.parse_args()
    OUT.mkdir(parents=True, exist_ok=True)
    generate()

    cases = json.loads((FIXTURES / "cases.json").read_text())
    results = [run_case(case) for case in cases]
    write_results(OUT / "oracle.json", results)
    expected = FIXTURES / "expected.json"
    if args.write_expected:
        write_results(expected, results)
    elif json.loads(expected.read_text()) != results:
        raise ValueError("C++ asset source lookup differs from expected.json")
    print(f"{len(results)} matching source cases")

    differences = json.loads((FIXTURES / "differences.json").read_text())
    observations = []
    for case in differences:
        result = run_case(case)
        if result != case["native_expected"]:
            raise ValueError(f"{case['name']}: unexpected native result: {result!r}")
        observations.append({"name": case["name"], "result": result})
    write_results(OUT / "oracle-differences.json", observations)
    print(f"{len(observations)} separate native observations")


if __name__ == "__main__":
    main()
