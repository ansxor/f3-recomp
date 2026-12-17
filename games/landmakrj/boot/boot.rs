use super::GameBootSpec;
use f3rt_machine::Machine;

pub fn boot() -> Option<GameBootSpec> {
    Some(GameBootSpec {
        complete: boot_complete,
        frame_limit: 1200,
    })
}

fn boot_complete(machine: &Machine) -> bool {
    machine.cpu.cacr == 1
}
