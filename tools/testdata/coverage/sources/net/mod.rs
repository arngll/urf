mod wire;

pub fn open() -> bool {
    wire::ready()
}

#[cfg(all(test, fixture_loom))]
mod loom_models;

#[cfg(fixture_loom)]
mod channel;
