//! Topological order of authored objects for staged scene construction and drawing.
use super::SceneInput;
use std::sync::atomic::{AtomicBool, Ordering};

/// Both lists use slots in the authored scene order. A parent must be
/// constructed first, but only an explicit dependency affects drawing order.
#[derive(Debug)]
pub struct SceneObjectOrder {
    creation: Vec<u32>,
    render: Vec<u32>,
    dependencies: Vec<Vec<u32>>,
    separate_render: bool,
}

impl SceneObjectOrder {
    pub fn creation(&self) -> &[u32] {
        &self.creation
    }

    pub fn render(&self) -> &[u32] {
        &self.render
    }

    pub fn dependencies(&self) -> &[Vec<u32>] {
        &self.dependencies
    }

    pub(crate) fn separate_render_order(&self) -> Option<&[u32]> {
        self.separate_render.then_some(&self.render)
    }

    pub(super) fn compile(
        scene: &SceneInput,
        cancel: &AtomicBool,
    ) -> Result<Self, ObjectOrderError> {
        checkpoint(cancel)?;
        let count = scene.objects.len();
        if u32::try_from(count).is_err() {
            return Err(ObjectOrderError::TooManyObjects);
        }
        let mut ids = reserved(count)?;
        for (slot, object) in scene.objects.iter().enumerate() {
            checkpoint(cancel)?;
            ids.push((object.common.id, slot as u32));
        }
        ids.sort_unstable();
        checkpoint(cancel)?;
        for pair in ids.windows(2) {
            if pair[0].0 == pair[1].0 {
                return Err(ObjectOrderError::DuplicateId(pair[0].0));
            }
        }

        let slot_for = |id| {
            ids.binary_search_by_key(&id, |&(candidate, _)| candidate)
                .ok()
                .map(|index| ids[index].1)
        };
        let mut links = reserved(count)?;
        for object in &scene.objects {
            checkpoint(cancel)?;
            let id = object.common.id;
            let parent = object
                .common
                .parent
                .map(|parent_id| {
                    slot_for(parent_id).ok_or(ObjectOrderError::MissingParent { id, parent_id })
                })
                .transpose()?;
            let mut dependencies = reserved(object.common.dependencies.len())?;
            for &dependency in &object.common.dependencies {
                checkpoint(cancel)?;
                // Native scenes skip stale and self dependency edges.
                if dependency != id
                    && let Some(slot) = slot_for(dependency)
                {
                    dependencies.push(slot);
                }
            }
            links.push(Links {
                id,
                parent,
                dependencies,
            });
        }

        let slots = 0..count as u32;
        let render = visit(&links, slots.clone(), Edges::Dependencies, cancel)?;
        let (creation, separate_render) = match visit(&links, slots, Edges::Combined, cancel) {
            Ok(order) => (order, false),
            Err(ObjectOrderError::Cycle { .. }) => {
                // Constructors may read a dependency's base FBO. Retain render
                // order where the mandatory parent order permits it.
                (
                    visit(&links, render.iter().copied(), Edges::Parents, cancel)?,
                    true,
                )
            }
            Err(error) => return Err(error),
        };
        let mut dependencies = reserved(count)?;
        for link in links {
            dependencies.push(link.dependencies);
        }
        Ok(Self {
            creation,
            render,
            dependencies,
            separate_render,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectOrderError {
    Cancelled,
    Allocation,
    TooManyObjects,
    DuplicateId(i32),
    MissingParent { id: i32, parent_id: i32 },
    Cycle { id: i32 },
}

impl std::fmt::Display for ObjectOrderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "scene object order: {self:?}")
    }
}
impl std::error::Error for ObjectOrderError {}

struct Links {
    id: i32,
    parent: Option<u32>,
    dependencies: Vec<u32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Visit {
    New,
    Active,
    Done,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Edges {
    Parents,
    Dependencies,
    Combined,
}

fn visit(
    links: &[Links],
    roots: impl IntoIterator<Item = u32>,
    edges: Edges,
    cancel: &AtomicBool,
) -> Result<Vec<u32>, ObjectOrderError> {
    let mut state = reserved(links.len())?;
    state.resize(links.len(), Visit::New);
    let mut stack = reserved(links.len())?;
    let mut order = reserved(links.len())?;
    for root in roots {
        checkpoint(cancel)?;
        if state[root as usize] != Visit::New {
            continue;
        }
        state[root as usize] = Visit::Active;
        stack.push((root, 0));
        while let Some((slot, next)) = stack.last_mut() {
            checkpoint(cancel)?;
            let index = *slot as usize;
            let node = &links[index];
            let dependencies = if edges == Edges::Parents {
                &[]
            } else {
                node.dependencies.as_slice()
            };
            let child = if *next == dependencies.len() && edges != Edges::Dependencies {
                node.parent
            } else {
                dependencies.get(*next).copied()
            };
            if let Some(child) = child {
                *next += 1;
                match state[child as usize] {
                    Visit::Active => {
                        return Err(ObjectOrderError::Cycle {
                            id: links[child as usize].id,
                        });
                    }
                    Visit::New => {
                        state[child as usize] = Visit::Active;
                        stack.push((child, 0));
                    }
                    Visit::Done => {}
                }
            } else {
                state[index] = Visit::Done;
                order.push(*slot);
                stack.pop();
            }
        }
    }
    Ok(order)
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), ObjectOrderError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(ObjectOrderError::Cancelled);
    }
    Ok(())
}

fn reserved<T>(count: usize) -> Result<Vec<T>, ObjectOrderError> {
    let mut result = Vec::new();
    result
        .try_reserve_exact(count)
        .map_err(|_| ObjectOrderError::Allocation)?;
    Ok(result)
}
