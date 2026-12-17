pub mod input;
pub mod input_script;

#[cfg(any(test, feature = "fixture"))]
pub mod fixture;

pub use input::{
    LOCAL_CONTROL_COUNT, LOCAL_INPUT_MASK, LOCAL_PLAYER_COUNT, LocalInputWord, apply_local_inputs,
};
pub use input_script::InputScript;
