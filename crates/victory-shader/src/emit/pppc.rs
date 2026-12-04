//! Keep empty waves in the PPPC shadow shader until its depth reductions.

use super::{Options, lower};
use crate::ir::{EXEC, Program, Reg};
use crate::native::StageIo;
use crate::structure::Structured;
use crate::{NativeProgram, ShaderError};

const SAVE_BOUNDS_MASK: usize = 0x164;
const EARLY_EXIT: usize = 0x168;
const DEPTH_REDUCTIONS: usize = 0x1107c;

/// A wave with no in-bounds pixels ordinarily branches directly to the end.
/// Keep those lanes in the group so they can take part in the shared-memory
/// barriers used to reduce depth across each console wave's two Metal halves.
pub(super) fn keep_empty_waves(
    native: &NativeProgram,
    options: Options,
    code: &mut [u8],
) -> Result<(), ShaderError> {
    if !(native.wave64 && options.host_wave32 && options.halves_exchange)
        || !matches!(&native.io, StageIo::Cs(cs) if cs.threads == [8, 16, 1])
    {
        return Err(ShaderError::Malformed(
            "PPPC wave64 group or exchange settings",
        ));
    }
    let branch = code
        .get_mut(EARLY_EXIT..EARLY_EXIT + 4)
        .filter(|word| *word == 0xbf89_0005u32.to_le_bytes())
        .ok_or(ShaderError::Malformed("PPPC EXEC branch"))?;
    // Both paths now go to 0x180 with the shader's original EXEC value.
    branch.copy_from_slice(&0xbf82_0005u32.to_le_bytes());
    Ok(())
}

/// All lanes must reach the reduction block once, and the lanes enabled by
/// the original bounds check must still be the only ones able to write.
pub(super) fn verify(program: &Program, st: &Structured) -> Result<(), ShaderError> {
    let bounds = program
        .blocks
        .iter()
        .flat_map(|block| &block.insts)
        .find(|inst| inst.machine.offset == SAVE_BOUNDS_MASK)
        .and_then(|inst| inst.write(Reg::S(EXEC)))
        .and_then(|value| st.masks.get(&value).copied())
        .ok_or(ShaderError::Malformed("PPPC bounds EXEC mask"))?;
    let once = lower::lds_order::once(program);
    if !program
        .blocks
        .iter()
        .zip(once)
        .any(|(block, once)| block.offset == DEPTH_REDUCTIONS && once)
    {
        return Err(ShaderError::Malformed(
            "PPPC depth reductions outside a shared block",
        ));
    }
    for (index, block) in program.blocks.iter().enumerate() {
        for inst in &block.insts {
            let name = inst.name();
            if name.contains("store") || name.contains("atomic") {
                let exec = inst
                    .read(Reg::S(EXEC))
                    .and_then(|value| st.masks.get(&value).copied())
                    .ok_or(ShaderError::Malformed(
                        "PPPC write without a tracked EXEC mask",
                    ))?;
                if st
                    .bools
                    .meet(&[(st.reach[index], true), (exec, true), (bounds, false)])
                {
                    return Err(ShaderError::Malformed(
                        "PPPC write outside the original bounds mask",
                    ));
                }
            }
        }
    }
    Ok(())
}
