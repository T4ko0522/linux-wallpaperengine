"""Run from repository root, inside the Nix dev shell. No GL/material loading.
Extract the current ModelParser::parse body and substitute only material loading
and the output struct; JSON/VectorBuilder conversions are the production headers.
"""
import json
import pathlib
import subprocess
import signal
import resource

root = pathlib.Path('.')
out = root / '.cache/rewrite/p3-model-input'
fixtures = root / 'crates/scene/tests/fixtures/input_model'
out.mkdir(parents=True, exist_ok=True)
resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
source = (root / 'src/WallpaperEngine/Data/Parsers/ModelParser.cpp').read_text()
body = source.split('ModelUniquePtr ModelParser::parse', 1)[1].split('{', 1)[1]
body = body.replace('MaterialParser::load (project, material)', 'material')
code = r'''
#include "WallpaperEngine/Data/JSON.h"
#include <iostream>
#include <memory>
using WallpaperEngine::Data::JSON::JSON;
struct ModelStruct {
 std::string filename, material;
 bool solidlayer, fullscreen, passthrough, autosize, nopadding;
 std::optional<int> width, height;
 std::optional<std::string> puppet;
 glm::vec2 cropoffset;
};
std::unique_ptr<ModelStruct> parse(const JSON& file, const std::string& filename) {
''' + body + r'''
int main() {
 try {
 JSON input; std::cin >> input;
 auto m = parse(input, "metadata.json");
 JSON o = {{"material", m->material}, {"solidlayer", m->solidlayer}, {"fullscreen", m->fullscreen},
 {"passthrough", m->passthrough}, {"autosize", m->autosize}, {"nopadding", m->nopadding},
 {"cropoffset", {m->cropoffset.x, m->cropoffset.y}}};
 o["width"] = m->width ? JSON(*m->width) : JSON(nullptr);
 o["height"] = m->height ? JSON(*m->height) : JSON(nullptr);
 o["puppet"] = m->puppet ? JSON(*m->puppet) : JSON(nullptr);
 std::cout << o.dump();
 } catch (...) { std::cout << "\"rejected\""; }
}
'''
(out / 'oracle.cpp').write_text(code)
subprocess.run(['c++', '-std=c++20', '-Isrc', '-Isrc/External/json/include', str(out / 'oracle.cpp'),
                'src/WallpaperEngine/Logging/Log.cpp', '-o', str(out / 'oracle')], check=True)
results = []
diagnostics = []
for case in json.loads((fixtures / 'models.json').read_text()):
    p = subprocess.run([str(out / 'oracle')], input=json.dumps(case), text=True, capture_output=True)
    if p.returncode != 0:
        assert p.returncode == -signal.SIGABRT and ('type_error' in p.stderr or 'Invalid vector format' in p.stderr), p.stderr
    diagnostics.append({'returncode': p.returncode, 'stderr': p.stderr})
    results.append(json.loads(p.stdout) if p.returncode == 0 else 'rejected')
(out / 'oracle.json').write_text(json.dumps(results, indent=2) + '\n')
print(f'{len(results)} cases; output: {out / "oracle.json"}')
(out / 'oracle-diagnostics.json').write_text(json.dumps(diagnostics, indent=2) + '\n')
