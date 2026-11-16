"""Extract ObjectParser's common metadata, dispatch, and Sound parser.

Visual dispatch reports the selected kind without invoking payload parsers.
Properties are empty. This harness compiles no assets, GL, or JS runtime code.
Run from the repository root. Pass --write-expected to refresh the snapshot.
"""

import argparse
import hashlib
import json
import pathlib
import resource
import signal
import subprocess

OUT = pathlib.Path(".cache/rewrite/p3-object-input")
FIXTURES = pathlib.Path(__file__).parent
DATA = pathlib.Path("src/WallpaperEngine/Data")


def replace_one(source, old, new):
    if source.count(old) != 1:
        raise ValueError(f"Expected one C++ match for {old!r}")
    return source.replace(old, new, 1)


def extract(source, start, end):
    return start + source.split(start, 1)[1].split(end, 1)[0]


def generate():
    parser = (DATA / "Parsers/ObjectParser.cpp").read_text()
    extracted = extract(parser, "ObjectUniquePtr ObjectParser::parse (", "\nTextUniquePtr ObjectParser::parseText")
    # Use the real Object/Sound types from ObjectParser.h. Only the parser's
    # dependency on Project and the visual dispatch targets are substituted.
    body = replace_one(extracted, "const Project& project, const ImportedImageModel* model, ObjectData* common,\n    std::vector<ImportedImageEffect>* importedEffects", "std::string_view& kind")
    body = replace_one(body, "if (common) {\n\tbasedata = std::move (*common);\n    } else try {", "try {")
    body = replace_one(body, '    const auto imageIt', '    const Properties properties;\n    const auto imageIt')
    body = body.replace("project.properties", "properties")
    body = replace_one(body, '    if (importedEffects && !importedEffects->empty ()) {\n\tthrow std::runtime_error ("imported Image effects reference a non-Image");\n    }\n', "")
    for native, kind in (
        ("parseImage (it, project, std::move (basedata), *imageIt, model, importedEffects)", "image"),
        ("parseParticle (it, project, std::move (basedata), ancestors, childDefinitions)", "particle"),
        ("parseText (it, project, std::move (basedata))", "text"),
    ):
        body = replace_one(
            body,
            f"return {native};",
            f'kind = "{kind}";\n\treturn std::make_unique<Object> (std::move (basedata));',
        )
    for start, kind in (
        ("return parseSound (", "sound"),
        ('sLog.error ("Light objects', "light"),
        ('sLog.error ("VolumeLight objects', "shape"),
        ('if (!it.optional ("solid"', "base"),
    ):
        body = replace_one(body, start, f'kind = "{kind}";\n\t{start}')
    body = body.replace("ObjectParser::", "")
    code = r'''
#include "WallpaperEngine/Data/Parsers/ObjectParser.h"
#include <iostream>
#include <string_view>
using namespace WallpaperEngine::Data::Model;
using WallpaperEngine::Data::JSON::JSON;

std::vector<int> parseDependencies (const JSON&);
SoundUniquePtr parseSound (const JSON&, ObjectData);
''' + body + r'''
JSON setting (const UserSetting& s) {
    auto& value = *s.value;
    JSON data;
    switch (value.getType ()) {
    case DynamicValue::Null: data = nullptr; break;
    case DynamicValue::Boolean: data = value.getBool (); break;
    case DynamicValue::Int: data = value.getInt (); break;
    case DynamicValue::Float: data = value.getFloat (); break;
    case DynamicValue::String: data = value.getString (); break;
    case DynamicValue::Vec2: {
        auto v = value.getVec2 ();
        data = {v.x, v.y};
        break;
    }
    case DynamicValue::Vec3: {
        auto v = value.getVec3 ();
        data = {v.x, v.y, v.z};
        break;
    }
    case DynamicValue::Vec4: {
        auto v = value.getVec4 ();
        data = {v.x, v.y, v.z, v.w};
        break;
    }
    }

    JSON properties = JSON::object ();
    for (const auto& [key, property] : value.getProperties ()) {
        properties[key] = setting (*property);
    }
    return {
        {"type", value.getType ()}, {"value", data},
        {"script", value.getScriptSource () ? JSON (*value.getScriptSource ()) : JSON (nullptr)},
        {"properties", properties},
        {"condition", s.condition ? JSON {{"name", s.condition->name}, {"condition", s.condition->condition}} : JSON (nullptr)},
    };
}

int main () {
    sLog.addError (&std::cerr);
    try {
        JSON input;
        std::cin >> input;
        std::string_view kind;
        const auto object = parse (input, kind);
        JSON common = {
            {"id", object->id}, {"name", object->name}, {"dependencies", object->dependencies},
            {"parent", object->parent ? JSON (*object->parent) : JSON (nullptr)},
            {"origin", setting (*object->origin)}, {"scale", setting (*object->groupScale)},
            {"angles", setting (*object->groupAngles)}, {"visible", setting (*object->groupVisible)},
        };
        JSON sound = nullptr;
        if (const auto* typed = dynamic_cast<const Sound*> (object.get ())) {
            sound = {
                {"sounds", typed->sounds},
                {"playbackmode", typed->playbackmode ? JSON (*typed->playbackmode) : JSON (nullptr)},
            };
        }
        std::cout << JSON {{"kind", kind}, {"common", common}, {"sound", sound}}.dump ();
    } catch (const std::exception& error) {
        std::cerr << error.what () << '\n';
        std::cout << "\"rejected\"";
    }
}
'''
    cpp = OUT / "oracle.cpp"
    cpp.write_text(code)
    dynamic = replace_one(
        (DATA / "Model/DynamicValue.cpp").read_text(),
        '#include "WallpaperEngine/Scripting/ScriptEngine.h"\n',
        "",
    )
    dynamic_cpp = OUT / "oracle-dynamic.cpp"
    dynamic_cpp.write_text(dynamic)
    print("Extracted ObjectParser SHA256:", hashlib.sha256(extracted.encode()).hexdigest(), flush=True)
    subprocess.run(
        [
            "c++", "-std=c++20", "-Isrc", "-Isrc/External/json/include",
            "-Isrc/WallpaperEngine/Data/Model", cpp, dynamic_cpp,
            DATA / "Parsers/DynamicValueParser.cpp", DATA / "Parsers/UserSettingParser.cpp",
            DATA / "JSON.cpp", DATA / "Builders/ColorBuilder.cpp",
            "src/WallpaperEngine/Logging/Log.cpp", "-o", OUT / "oracle",
        ],
        check=True,
    )


def run(cases):
    results = []
    diagnostics = []
    for case in cases:
        payload = case["raw_json"] if "raw_json" in case else json.dumps(case["input"], allow_nan=False)
        result = subprocess.run(
            [OUT / "oracle"],
            input=payload,
            text=True,
            capture_output=True,
            timeout=5,
        )
        # Verify known noexcept termination independently of recoverable errors.
        if case.get("native_abort"):
            if result.returncode != -signal.SIGABRT or "type_error" not in result.stderr:
                raise RuntimeError(f"{case['name']}: unexpected native termination {result}")
            value = "rejected"
        else:
            result.check_returncode()
            value = json.loads(result.stdout)
        results.append(value)
        diagnostics.append(
            {"name": case["name"], "returncode": result.returncode, "stderr": result.stderr}
        )
    return results, diagnostics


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
    # Snapshot the authored fixture objects, and fail if they drift from source.
    for case in cases:
        if source := case.get("source"):
            path, index = source
            actual = json.loads(pathlib.Path(path).read_text())["objects"][index]
            if actual != case["input"]:
                raise ValueError(f"ABI fixture changed: {path} objects[{index}]")
    results, diagnostics = run(cases)
    write_results(OUT / "oracle.json", results)
    write_results(OUT / "oracle-diagnostics.json", diagnostics)

    expected = FIXTURES / "expected.json"
    if args.write_expected:
        write_results(expected, results)
    elif json.loads(expected.read_text()) != results:
        raise ValueError("C++ ObjectParser output differs from expected.json")
    print(f"{len(results)} ObjectParser cases")

    # Keep intentional differences separate. Rust tests floating-point overflow
    # independently to avoid undefined float-to-int casts in the native harness.
    differences = json.loads((FIXTURES / "differences.json").read_text())
    difference_results, difference_diagnostics = run(differences)
    write_results(OUT / "oracle-differences.json", difference_results)
    write_results(OUT / "oracle-difference-diagnostics.json", difference_diagnostics)
    print(f"{len(difference_results)} separate native behavior cases")


if __name__ == "__main__":
    main()
