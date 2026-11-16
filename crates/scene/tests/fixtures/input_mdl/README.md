`generate.py` reproduces the mesh/rig/animation fixture in
`PuppetWarp.cpp` for all supported version combinations. `transformed.mdl`
uses non-identity root and child bind matrices in column-major order.

`generate_card_0019.py` re-encodes the puppet-effects card as MDLV0019,
MDLS0002 and MDLA0005 for the Rust Scene backend's draw test.

`oracle.cpp` runs the production `parsePuppet` without GL and serializes its
public mesh, bones and clips. The corresponding JSON files are its output;
`card.json` is the output for `tests/rewrite/fixtures/puppet-effects/models/card.mdl`.
Regenerate from the repository root with a C++20 compiler, GLM, and the
vendored nlohmann JSON headers:

```sh
python3 crates/scene/tests/fixtures/input_mdl/generate.py
c++ -std=c++20 -I src -I src/External/json/include -I "$GLM_INCLUDE" \
  crates/scene/tests/fixtures/input_mdl/oracle.cpp \
  src/WallpaperEngine/Data/Parsers/PuppetParser.cpp -o /tmp/mdl-oracle
for f in crates/scene/tests/fixtures/input_mdl/*.mdl; do
  [ "${f##*/}" = card-0019.mdl ] && continue
  /tmp/mdl-oracle "$f" > "${f%.mdl}.json"
done
/tmp/mdl-oracle tests/rewrite/fixtures/puppet-effects/models/card.mdl \
  > crates/scene/tests/fixtures/input_mdl/card.json
```
