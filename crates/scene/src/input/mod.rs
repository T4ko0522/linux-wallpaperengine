//! Bounded, GL-free input parsing. This is not yet wired to native scene loading.
mod reader;
pub use reader::{CheckedReader, ErrorKind, ParseError, ReadBudget, checked_range};
mod package;
pub use package::{AssetName, InputLimits, PackageAssets, PackageEntry, PackageIndex};
mod assets;
pub use assets::DirectoryAssets;
mod source;
pub use source::{AssetOrigin, AssetSource, LoadedAsset, SceneAssetSources};
mod project;
pub use project::{ProjectKind, ProjectMetadata, RawProject};
mod property;
pub use property::{ComboOption, ComboValue, PropertyDefinition, PropertyKind, RawProperty};
mod tex;
pub use tex::{
    RawTex, Tex, TexAnimation, TexAnimationVersion, TexContainer, TexEmbeddedFormat, TexFrame,
    TexLimits, TexMipmap, TexSpritesheet, TextureFormat,
};
mod tex_metadata;
pub use tex_metadata::{RawTexMetadata, TexMetadata, TexSpritesheetSequence};
mod mdl;
pub use mdl::{
    Mdl, MdlAuxiliaryElement, MdlAuxiliaryTrack, MdlBone, MdlBoneDirection, MdlClip, MdlClipMarker,
    MdlFrame, MdlIkGroup, MdlIkRule, MdlIkSubgroup, MdlLimits, MdlVersion, MdlVertex, RawMdl,
};
mod model;
pub use model::{ModelMetadata, RawModel};
mod material;
mod pass;
pub use material::{
    BlendingMode, CullingMode, DepthTestMode, DepthWriteMode, MaterialMetadata, MaterialPass,
    RawMaterial,
};
mod effect;
pub use effect::{
    EffectCommand, EffectFbo, EffectMetadata, EffectPass, EffectPassRoute, RawEffect,
};

mod scene_settings;
pub use scene_settings::{
    CameraSettings, GeneralSettings, RawSceneSettings, SceneProjection, SceneSettings,
    SettingReference, SettingValue, UserSetting,
};

mod object;

pub use object::{ObjectInput, ObjectKind, ObjectMetadata, RawObject, SoundPayload};

mod text;
pub use text::TextPayload;

mod image;
pub use image::{
    ImageAnimationLayer, ImageEffectPassOverride, ImageEffectReference, ImagePayload,
    InstanceTexturePatch,
};

mod particle;
mod particle_behavior;
mod particle_definition;
pub use particle::{
    ParticleInstanceOverride, ParticlePayload, ParticleSource, RawParticleDefinition,
};
pub use particle_behavior::{
    ParticleInitializer, ParticleOperator, ParticleTurbulence, ParticleTurbulentVelocityRandom,
    ParticleVortex,
};
pub use particle_definition::{
    ParticleChild, ParticleControlPoint, ParticleDefinition, ParticleEmitter, ParticleRenderer,
};

mod scene;
pub use scene::{RawScene, SceneInput};
mod resolve;
pub use resolve::{
    AssetDocument, ObjectAssetLinks, ResolveLimits, ResolveLocation, ResolvedEffect, ResolvedModel,
    ResolvedParticle, SceneAssetGraph, SceneResolveError, load_scene_assets,
};
