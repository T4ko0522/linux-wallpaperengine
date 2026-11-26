use crate::{Budget, Error, budget::Reservation, input::ScenePackages};
use legacy_scene::{
    PackageEntry, PackageSource, Plan, PlanOptions, Text, compiler_identity_into,
    compiler_identity_size,
};
use std::os::fd::AsFd;

// Each plan is exclusively owned by one worker or explicit CPU handoff.
// ABI immutable operations permit independent plans to execute concurrently.
// Submission/polling/cancellation never borrow a native plan.
const MAX_JSON: usize = 32 << 20;

pub(crate) struct NativePlan(Plan);

#[derive(Debug)]
pub(crate) struct PreparedPackages {
    pub(crate) packages: ScenePackages,
    pub(crate) storage: Reservation,
}

impl PackageSource for PreparedPackages {
    fn lookup(&self, mount: u32, name: &[u8]) -> Option<PackageEntry<'_>> {
        let (file, entry) = self.packages.lookup(mount, name)?;
        Some(PackageEntry {
            fd: file.as_fd(),
            offset: entry.offset(),
            length: entry.length(),
        })
    }
}

impl NativePlan {
    pub(crate) fn plan(&self) -> &Plan {
        &self.0
    }

    pub(crate) fn into_plan(self) -> Plan {
        self.0
    }

    pub(crate) fn create(
        project: &str,
        assets: &str,
        properties: &[(String, String)],
        generation: u64,
        budget: &Budget,
        meshes: Option<(&[u8], Option<PreparedPackages>)>,
        debug: &legacy_scene::RenderDebug,
    ) -> Result<Self, Error> {
        // Both borrowed property arrays coexist during Plan::create. The
        // original strings remain covered by the scheduler's input charge.
        let entry_size =
            size_of::<(Text<'_>, Text<'_>)>() + size_of::<legacy_scene::raw::PlanProperty>();
        let bytes = properties
            .len()
            .checked_mul(entry_size)
            .ok_or(crate::BudgetError::Capacity)?;
        let _reservation = budget.reserve(bytes)?;
        let mut text_properties = Vec::with_capacity(properties.len());
        for (name, value) in properties {
            text_properties.push((
                Text::new(name).map_err(native_error)?,
                Text::new(value).map_err(native_error)?,
            ));
        }
        let options = PlanOptions {
            generation,
            project_directory: Text::new(project).map_err(native_error)?,
            assets_directory: Text::new(assets).map_err(native_error)?,
            properties: &text_properties,
            debug,
        };
        let plan = match meshes {
            Some((packet, Some(packages))) => Plan::create_with_packages(
                &options,
                packet,
                packages.packages.mount_mask(),
                packages,
            ),
            Some((packet, None)) => Plan::create_with_meshes(&options, packet),
            None => Plan::create(&options),
        }
        .map_err(native_error)?;
        Ok(Self(plan))
    }
    pub(crate) fn retain_mesh_storage(&mut self, storage: Reservation) {
        self.0.retain_mesh_storage(storage);
    }

    pub(crate) fn add_texture_segments(
        &mut self,
        packet: &[u8],
        mipmaps: &[&[u8]],
        storage: Reservation,
    ) -> Result<(), Error> {
        self.0
            .add_texture_segments(packet, mipmaps)
            .map_err(native_error)?;
        self.0.retain_texture_storage(storage);
        Ok(())
    }

    pub(crate) fn count(&self) -> Result<u32, Error> {
        self.plan().count().map_err(native_error)
    }

    pub(crate) fn variant(
        &self,
        index: u32,
        budget: &Budget,
    ) -> Result<(String, Reservation), Error> {
        copy(budget, self.plan().variant_size(index), |buffer| {
            self.plan().copy_variant_into(index, buffer)
        })
    }

    pub(crate) fn convert(
        &self,
        index: u32,
        budget: &Budget,
    ) -> Result<(String, Reservation), Error> {
        let conversion = self.plan().convert(index).map_err(native_error)?;
        copy(budget, conversion.copy_size(), |buffer| {
            conversion.copy_into(buffer)
        })
    }
}

pub(crate) fn identity(budget: &Budget) -> Result<(String, Reservation), Error> {
    copy(budget, compiler_identity_size(), compiler_identity_into)
}

fn copy(
    budget: &Budget,
    required: Result<usize, legacy_scene::Error>,
    read: impl FnOnce(&mut [u8]) -> Result<usize, legacy_scene::Error>,
) -> Result<(String, Reservation), Error> {
    let required = required.map_err(native_error)?;
    if required == 0 || required > MAX_JSON + 1 {
        return Err(Error::InvalidMetadata);
    }
    let reservation = budget.reserve(required)?;
    let mut bytes = vec![0; required];
    if read(&mut bytes).map_err(native_error)? != required || bytes.pop() != Some(0) {
        return Err(Error::InvalidMetadata);
    }
    let json = String::from_utf8(bytes).map_err(|_| Error::InvalidMetadata)?;
    Ok((json, reservation))
}

fn native_error(error: legacy_scene::Error) -> Error {
    Error::Native(String::from_utf8_lossy(&error.message).into_owned())
}
