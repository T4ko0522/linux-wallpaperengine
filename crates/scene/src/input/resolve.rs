//! Resolve scene metadata and puppet meshes without evaluating animation or preparing rendering.
use super::{
    AssetName, AssetOrigin, EffectMetadata, ErrorKind, InputLimits, LoadedAsset, MaterialMetadata,
    Mdl, MdlLimits, ModelMetadata, ParseError, RawEffect, RawMaterial, RawMdl, RawModel, RawScene,
    ReadBudget, SceneAssetSources, SceneInput,
};
use super::{ParticleDefinition, ParticleSource, RawParticleDefinition};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Debug, Clone, Copy)]
pub struct ResolveLimits {
    pub input: InputLimits,
    /// Per-document puppet input, decode work and output bounds.
    pub mdl: MdlLimits,
    /// Cumulative conservative JSON payload estimates across unique typed documents.
    /// Each charge is the lesser of the per-document cap and 129 bytes per source
    /// byte (at most one estimated 128-byte token per source byte plus the source).
    pub max_json_bytes: u64,
    /// Cumulative decoded allocation requests across unique puppet documents.
    pub max_mdl_output_bytes: u64,
    /// Unique typed documents, including the scene root; this is not a heap budget.
    pub max_documents: usize,
    /// Edges encountered in parsed documents, including repeated edges to cached targets.
    /// A cached document's outgoing edges are counted only when it is first loaded.
    pub max_references: usize,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveLocation {
    Scene,
    ParticleDefinition {
        object: usize,
    },
    ParticleMaterial {
        object: usize,
        definition: Option<AssetName>,
    },
    ImageModel {
        object: usize,
    },
    ModelMaterial {
        model: AssetName,
    },
    ModelPuppet {
        model: AssetName,
    },
    ImageEffect {
        object: usize,
        effect: usize,
    },
    EffectMaterial {
        effect: AssetName,
        pass: usize,
    },
}
#[derive(Debug)]
pub struct SceneResolveError {
    pub location: ResolveLocation,
    pub reference: Vec<u8>,
    pub cause: ParseError,
}
impl std::fmt::Display for SceneResolveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "scene asset {:?} ({:?}): {}",
            String::from_utf8_lossy(&self.reference),
            self.location,
            self.cause
        )
    }
}
impl std::error::Error for SceneResolveError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.cause)
    }
}
#[derive(Debug)]
pub struct AssetDocument<T> {
    pub origin: AssetOrigin,
    pub input: T,
}
#[derive(Debug)]
pub struct ResolvedModel {
    document: AssetDocument<ModelMetadata>,
    material: Arc<AssetDocument<MaterialMetadata>>,
    puppet: Option<Arc<AssetDocument<Mdl>>>,
}
impl ResolvedModel {
    pub fn document(&self) -> &AssetDocument<ModelMetadata> {
        &self.document
    }
    pub fn material(&self) -> &Arc<AssetDocument<MaterialMetadata>> {
        &self.material
    }
    pub fn puppet(&self) -> Option<&Arc<AssetDocument<Mdl>>> {
        self.puppet.as_ref()
    }
}
#[derive(Debug)]
pub struct ResolvedEffect {
    document: AssetDocument<EffectMetadata>,
    pass_materials: Vec<Option<Arc<AssetDocument<MaterialMetadata>>>>,
}
impl ResolvedEffect {
    pub fn document(&self) -> &AssetDocument<EffectMetadata> {
        &self.document
    }
    pub fn pass_materials(&self) -> &[Option<Arc<AssetDocument<MaterialMetadata>>>] {
        &self.pass_materials
    }
}
#[derive(Debug)]
pub struct ResolvedParticle {
    document: AssetDocument<ParticleDefinition>,
    material: Option<Arc<AssetDocument<MaterialMetadata>>>,
}
impl ResolvedParticle {
    pub fn document(&self) -> &AssetDocument<ParticleDefinition> {
        &self.document
    }
    pub fn material(&self) -> Option<&Arc<AssetDocument<MaterialMetadata>>> {
        self.material.as_ref()
    }
}
#[derive(Debug)]
pub enum ObjectAssetLinks {
    Image {
        model: Arc<ResolvedModel>,
        effects: Vec<Arc<ResolvedEffect>>,
    },
    ParticleInline {
        material: Option<Arc<AssetDocument<MaterialMetadata>>>,
    },
    ParticleExternal {
        definition: Arc<ResolvedParticle>,
    },
    None,
}
/// Resolved scene documents and puppet inputs. Textures, shaders, child references
/// and object relationships remain unbound. All sharing is local to this load.
#[derive(Debug)]
pub struct SceneAssetGraph {
    origin: AssetOrigin,
    input: SceneInput,
    objects: Vec<ObjectAssetLinks>,
}
impl SceneAssetGraph {
    pub fn origin(&self) -> &AssetOrigin {
        &self.origin
    }
    pub fn input(&self) -> &SceneInput {
        &self.input
    }
    pub fn objects(&self) -> &[ObjectAssetLinks] {
        &self.objects
    }
}
/// Load and validate the scene and its model, effect, and particle JSON dependencies.
/// References are relative to the asset roots, not the referring document's directory.
/// Missing particle definitions or materials fail verification; native rendering may
/// instead continue with defaults. Instance overrides remain in `SceneInput` and are
/// not applied to shared materials. This load does not provide a filesystem snapshot.
pub fn load_scene_assets(
    sources: &mut SceneAssetSources,
    name: AssetName,
    limits: ResolveLimits,
    budget: &mut ReadBudget<'_>,
) -> Result<SceneAssetGraph, SceneResolveError> {
    let mut loader = Loader {
        sources,
        budget,
        limits,
        json_bytes: limits.max_json_bytes,
        mdl_output_bytes: limits.max_mdl_output_bytes,
        documents: 0,
        references: 0,
        models: BTreeMap::new(),
        materials: BTreeMap::new(),
        puppets: BTreeMap::new(),
        effects: BTreeMap::new(),
        particles: BTreeMap::new(),
    };
    let root = loader.document(name, ResolveLocation::Scene, |bytes, l, b| {
        RawScene::decode_read(bytes, l, b)?.validate(b)
    })?;
    let mut objects = Vec::new();
    for (index, object) in root.input.objects.iter().enumerate() {
        loader.checkpoint(&root.origin.name, ResolveLocation::Scene)?;
        objects.push(if let Some(image) = object.image() {
            ObjectAssetLinks::Image {
                model: loader.model(
                    &image.model_reference,
                    ResolveLocation::ImageModel { object: index },
                )?,
                effects: image
                    .effects
                    .iter()
                    .enumerate()
                    .map(|(effect, input)| {
                        loader.effect(
                            &input.file_reference,
                            ResolveLocation::ImageEffect {
                                object: index,
                                effect,
                            },
                        )
                    })
                    .collect::<Result<_, _>>()?,
            }
        } else if let Some(particle) = object.particle() {
            match &particle.source {
                ParticleSource::Inline(definition) => ObjectAssetLinks::ParticleInline {
                    material: definition
                        .material_reference
                        .as_ref()
                        .map(|path| {
                            loader.material(
                                path,
                                ResolveLocation::ParticleMaterial {
                                    object: index,
                                    definition: None,
                                },
                            )
                        })
                        .transpose()?,
                },
                ParticleSource::Reference(path) => ObjectAssetLinks::ParticleExternal {
                    definition: loader.particle(path, index)?,
                },
            }
        } else {
            ObjectAssetLinks::None
        });
    }
    loader.checkpoint(&root.origin.name, ResolveLocation::Scene)?;
    Ok(SceneAssetGraph {
        origin: root.origin,
        input: root.input,
        objects,
    })
}
struct Loader<'a, 'cancel> {
    sources: &'a mut SceneAssetSources,
    budget: &'a mut ReadBudget<'cancel>,
    limits: ResolveLimits,
    json_bytes: u64,
    mdl_output_bytes: u64,
    documents: usize,
    references: usize,
    models: BTreeMap<Vec<u8>, Arc<ResolvedModel>>,
    effects: BTreeMap<Vec<u8>, Arc<ResolvedEffect>>,
    particles: BTreeMap<Vec<u8>, Arc<ResolvedParticle>>,
    materials: BTreeMap<Vec<u8>, Arc<AssetDocument<MaterialMetadata>>>,
    puppets: BTreeMap<Vec<u8>, Arc<AssetDocument<Mdl>>>,
}
impl Loader<'_, '_> {
    fn error(
        location: ResolveLocation,
        reference: Vec<u8>,
        cause: ParseError,
    ) -> SceneResolveError {
        SceneResolveError {
            location,
            reference,
            cause,
        }
    }
    fn checkpoint(
        &self,
        name: &AssetName,
        location: ResolveLocation,
    ) -> Result<(), SceneResolveError> {
        self.budget
            .checkpoint(0)
            .map_err(|e| Self::error(location, name.as_bytes().to_vec(), e))
    }
    fn request(
        &mut self,
        reference: &str,
        location: ResolveLocation,
    ) -> Result<AssetName, SceneResolveError> {
        self.budget
            .checkpoint(0)
            .map_err(|e| Self::error(location.clone(), reference.as_bytes().to_vec(), e))?;
        if self.references >= self.limits.max_references {
            return Err(Self::error(
                location,
                reference.as_bytes().to_vec(),
                ParseError::new(0, ErrorKind::LimitExceeded),
            ));
        }
        self.references += 1;
        AssetName::new(reference.as_bytes().to_vec())
            .map_err(|e| Self::error(location, reference.as_bytes().to_vec(), e))
    }
    fn document<T>(
        &mut self,
        name: AssetName,
        location: ResolveLocation,
        decode: impl FnOnce(&[u8], InputLimits, &ReadBudget<'_>) -> Result<T, ParseError>,
    ) -> Result<AssetDocument<T>, SceneResolveError> {
        let max_bytes = self
            .limits
            .input
            .max_asset_bytes
            .min(self.limits.input.max_table_bytes);
        let loaded = self.read_document(&name, &location, max_bytes)?;
        let payload = (loaded.bytes.len() as u64)
            .saturating_mul(129)
            .min(self.limits.input.max_index_bytes);
        self.json_bytes = self.json_bytes.checked_sub(payload).ok_or_else(|| {
            Self::error(
                location.clone(),
                name.as_bytes().to_vec(),
                ParseError::new(0, ErrorKind::LimitExceeded),
            )
        })?;
        let input = decode(&loaded.bytes, self.limits.input, self.budget)
            .map_err(|e| Self::error(location, name.as_bytes().to_vec(), e))?;
        Ok(AssetDocument {
            origin: loaded.origin,
            input,
        })
    }
    fn read_document(
        &mut self,
        name: &AssetName,
        location: &ResolveLocation,
        max_bytes: u64,
    ) -> Result<LoadedAsset, SceneResolveError> {
        self.checkpoint(name, location.clone())?;
        if self.documents >= self.limits.max_documents
            || name.as_bytes().len() as u64 > u64::from(self.limits.input.max_string_bytes)
        {
            return Err(Self::error(
                location.clone(),
                name.as_bytes().to_vec(),
                ParseError::new(0, ErrorKind::LimitExceeded),
            ));
        }
        self.documents += 1;
        self.sources
            .read_bounded(name, max_bytes, self.budget)
            .map_err(|e| Self::error(location.clone(), name.as_bytes().to_vec(), e))
    }
    fn model(
        &mut self,
        reference: &str,
        location: ResolveLocation,
    ) -> Result<Arc<ResolvedModel>, SceneResolveError> {
        let name = self.request(reference, location.clone())?;
        if let Some(model) = self.models.get(name.as_bytes()) {
            return Ok(Arc::clone(model));
        }
        let document = self.document(name.clone(), location, |bytes, l, b| {
            RawModel::decode_read(bytes, l, b)?.validate()
        })?;
        let material = self.material(
            &document.input.material,
            ResolveLocation::ModelMaterial {
                model: name.clone(),
            },
        )?;
        let puppet = document
            .input
            .puppet
            .as_ref()
            .map(|path| self.puppet(path, &name))
            .transpose()?;
        let model = Arc::new(ResolvedModel {
            document,
            material,
            puppet,
        });
        self.models
            .insert(name.as_bytes().to_vec(), Arc::clone(&model));
        Ok(model)
    }
    fn puppet(
        &mut self,
        reference: &str,
        model: &AssetName,
    ) -> Result<Arc<AssetDocument<Mdl>>, SceneResolveError> {
        let location = ResolveLocation::ModelPuppet {
            model: model.clone(),
        };
        let name = self.request(reference, location.clone())?;
        if let Some(puppet) = self.puppets.get(name.as_bytes()) {
            return Ok(Arc::clone(puppet));
        }
        let limits = MdlLimits {
            max_output_bytes: self.limits.mdl.max_output_bytes.min(self.mdl_output_bytes),
            ..self.limits.mdl
        };
        let max_bytes = limits
            .max_input_bytes
            .min(self.limits.input.max_asset_bytes);
        let loaded = self.read_document(&name, &location, max_bytes)?;
        let input = RawMdl::from_read(loaded.bytes, limits, self.budget)
            .and_then(|raw| raw.validate(self.budget))
            .map_err(|e| Self::error(location, name.as_bytes().to_vec(), e))?;
        self.mdl_output_bytes -= input.decode_output_bytes();
        let puppet = Arc::new(AssetDocument {
            origin: loaded.origin,
            input,
        });
        self.puppets
            .insert(name.as_bytes().to_vec(), Arc::clone(&puppet));
        Ok(puppet)
    }
    fn particle(
        &mut self,
        reference: &str,
        object: usize,
    ) -> Result<Arc<ResolvedParticle>, SceneResolveError> {
        let location = ResolveLocation::ParticleDefinition { object };
        let name = self.request(reference, location.clone())?;
        if let Some(particle) = self.particles.get(name.as_bytes()) {
            return Ok(Arc::clone(particle));
        }
        let document = self.document(name.clone(), location, |bytes, l, b| {
            RawParticleDefinition::decode_read(bytes, l, b)?.validate(b)
        })?;
        let material = document
            .input
            .material_reference
            .as_ref()
            .map(|path| {
                self.material(
                    path,
                    ResolveLocation::ParticleMaterial {
                        object,
                        definition: Some(name.clone()),
                    },
                )
            })
            .transpose()?;
        let particle = Arc::new(ResolvedParticle { document, material });
        self.particles
            .insert(name.as_bytes().to_vec(), Arc::clone(&particle));
        Ok(particle)
    }
    fn effect(
        &mut self,
        reference: &str,
        location: ResolveLocation,
    ) -> Result<Arc<ResolvedEffect>, SceneResolveError> {
        let name = self.request(reference, location.clone())?;
        if let Some(effect) = self.effects.get(name.as_bytes()) {
            return Ok(Arc::clone(effect));
        }
        let document = self.document(name.clone(), location, |bytes, l, b| {
            RawEffect::decode_read(bytes, l, b)?.validate(b)
        })?;
        let mut pass_materials = Vec::new();
        for (pass, input) in document.input.passes.iter().enumerate() {
            let context = ResolveLocation::EffectMaterial {
                effect: name.clone(),
                pass,
            };
            self.checkpoint(&name, context.clone())?;
            pass_materials.push(
                input
                    .material_reference
                    .as_ref()
                    .map(|path| self.material(path, context))
                    .transpose()?,
            );
        }
        let effect = Arc::new(ResolvedEffect {
            document,
            pass_materials,
        });
        self.effects
            .insert(name.as_bytes().to_vec(), Arc::clone(&effect));
        Ok(effect)
    }
    fn material(
        &mut self,
        reference: &str,
        location: ResolveLocation,
    ) -> Result<Arc<AssetDocument<MaterialMetadata>>, SceneResolveError> {
        let name = self.request(reference, location.clone())?;
        if let Some(material) = self.materials.get(name.as_bytes()) {
            return Ok(Arc::clone(material));
        }
        let material = Arc::new(self.document(name.clone(), location, |bytes, l, b| {
            RawMaterial::decode_read(bytes, l, b)?.validate(b)
        })?);
        self.materials
            .insert(name.as_bytes().to_vec(), Arc::clone(&material));
        Ok(material)
    }
}
