//! Offline reconstruction of the simple vertex-fetch pair in a compact pack.
//! Refuse other layouts until their fetch and stage metadata can be checked.

use mix_game::{
    pipelines,
    shaderpack::{Graphics, InputElement, Stage},
};
use mix_gpu::pipeline::Prebuild;
use mix_shader::gfx10::{self, Cache, Fields, Instruction, NULL, Operand, Valu};
use mix_shader::ir::{self, Reg};
use mix_shader::native::{PsInput, StageIo, Usage, VsInput, VsOutput};
use mix_shader::{
    Container, FourCC, HwStage, NativeProgram, Part, ResourceType, RootParam, RootType,
    UsedResource,
};

const SPI_PS_INPUT_ADDR: usize = 0x2c;
const SPI_SHADER_COL_FORMAT: usize = 0x70;
const COLOR_FP16_ABGR: u32 = 4;
const DXGI_RGB32_FLOAT: u32 = 6;
const DXGI_RGBA8_UNORM: u32 = 28;

pub(super) fn build(g: &Graphics<'_>, named: &pipelines::Named) -> Result<Prebuild, String> {
    let [
        Some(pixel),
        Some(vertex),
        None,
        None,
        None,
        None,
        Some(fetch),
    ] = g.stages
    else {
        return Err("packed graphics needs one vertex, pixel and fetch stage".into());
    };
    if g.packet.len() != 388
        || word(g.packet, 0) != Some(0x4005_d808)
        || word(g.packet, SPI_SHADER_COL_FORMAT) != Some(COLOR_FP16_ABGR)
        || !g
            .samples()
            .is_some_and(|(_, count, _)| count & !0x0080_0000 == 1)
        || !g
            .target_formats()
            .is_some_and(|formats| formats[0] == DXGI_RGBA8_UNORM as u8 && formats[1..] == [0; 7])
        || !fetch.metadata.is_none_or(|meta| meta.is_empty())
    {
        return Err("unsupported packed graphics packet or color format".into());
    }
    let inputs = g
        .input_layout()
        .ok_or("packed graphics input layout is missing")?;
    let (attributes, scratch, return_pair) = parse_fetch(fetch.program, &inputs)
        .ok_or("unsupported packed vertex-fetch instructions or input layout")?;
    let vertex_program = vertex_program(vertex, &attributes, &scratch, return_pair)
        .ok_or("unsupported packed vertex bindings or outputs")?;
    let pixel_program = pixel_program(pixel, word(g.packet, SPI_PS_INPUT_ADDR))
        .ok_or("unsupported packed pixel interpolation or output")?;

    let vertex_in = signature(&[
        (inputs[0].semantic, inputs[0].index, 0, 0, 7),
        (inputs[1].semantic, inputs[1].index, 0, 1, 15),
    ]);
    // The helper's second attribute is exported unchanged and is the pixel
    // shader's sole interpolant. Give both sides the same semantic.
    let vertex_out = signature(&[("SV_Position", 0, 1, 0, 15), ("COLOR", 0, 0, 1, 15)]);
    let pixel_in = signature(&[("COLOR", 0, 0, 0, 15)]);
    let pixel_out = signature(&[("SV_Target", 0, 64, 0, 15)]);
    let stream = pipelines::stream(g, named, vertex.program, false, Some(pixel.program))
        .map_err(super::unnamed_state)?;
    // SAFETY: all stream pointers refer to the shaders and layout above.
    unsafe {
        Prebuild::graphics_native(
            stream.bytes(),
            (&vertex_program, &signatures(&vertex_in, &vertex_out)),
            (&pixel_program, &signatures(&pixel_in, &pixel_out)),
            1,
        )
    }
    .map_err(|error| error.to_string())
}

fn word(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

fn signatures<'a>(input: &'a [u8], output: &'a [u8]) -> Container<'a> {
    Container {
        parts: vec![
            Part {
                fourcc: FourCC::ISG1,
                data: input,
            },
            Part {
                fourcc: FourCC::OSG1,
                data: output,
            },
        ],
    }
}

fn signature(elements: &[(&str, u32, u32, u32, u32)]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut name_at = 8 + 32 * elements.len() as u32;
    let mut names = Vec::new();
    for word in [elements.len() as u32, 8] {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    for &(name, index, system_value, row, mask) in elements {
        for word in [0, name_at, index, system_value, 3, row, mask | mask << 8, 0] {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        names.extend_from_slice(name.as_bytes());
        names.push(0);
        name_at += name.len() as u32 + 1;
    }
    bytes.extend(names);
    bytes
}

fn compact_metadata(stage: Stage<'_>) -> Option<&[[u8; 32]]> {
    let bytes = stage.metadata?;
    let body_end = bytes.len().checked_sub(32)?;
    let (records, extra) = bytes.get(16..body_end)?.as_chunks::<32>();
    if word(bytes, 0)? != 2
        || usize::try_from(word(bytes, 4)?).ok()? != bytes.len().checked_sub(12)?
        || word(bytes, 8)?.checked_add(10)?.checked_mul(4)? as usize != stage.program.len()
        || !extra.is_empty()
        || word(bytes, body_end)? != 0x43
    {
        return None;
    }
    Some(records)
}

fn scalar(code: u8, dwords: u8) -> Operand {
    Operand::Scalar { code, dwords }
}
fn vector(reg: u8, dwords: u8) -> Operand {
    Operand::Vector { reg, dwords }
}

fn mov(inst: &Instruction, dst: Operand, src: Operand) -> bool {
    inst.name() == Some("s_mov_b32")
        && inst.fields(false)
            == Fields::Sop {
                dst: Some(dst),
                src: vec![src],
                imm: None,
            }
}

fn wait(inst: &Instruction, imm: u16) -> bool {
    inst.name() == Some("s_waitcnt") && inst.fields(false) == Fields::Sopp { imm }
}

/// One descriptor, two typed per-vertex loads, then a return. Check the
/// scratch registers as well as the values supplied by the host vertex fetch.
fn parse_fetch(code: &[u8], inputs: &[InputElement<'_>]) -> Option<([VsInput; 2], Vec<Reg>, u8)> {
    let [position, color] = inputs else {
        return None;
    };
    for (input, format) in [(position, DXGI_RGB32_FLOAT), (color, DXGI_RGBA8_UNORM)] {
        if input.format != format || input.slot != 0 || input.class != 0 || input.step_rate != 0 {
            return None;
        }
    }
    let insts = gfx10::decode(code).ok()?;
    let [
        index,
        save,
        zero,
        desc,
        ready,
        rgb,
        rgba,
        restore,
        done,
        ret,
    ] = insts.as_slice()
    else {
        return None;
    };
    let Fields::Valu(Valu {
        dst: Some(Operand::Vector {
            reg: index_reg,
            dwords: 1,
        }),
        ..
    }) = index.fields(false)
    else {
        return None;
    };
    let vertex_index = vector(index_reg, 1);
    let base_vertex = scalar(2, 1);
    if index.name() != Some("v_add_nc_u32")
        || index.fields(false)
            != Fields::Valu(Valu {
                dst: Some(vertex_index),
                src: vec![base_vertex, vector(0, 1)],
                ..Valu::default()
            })
        || !wait(ready, 0x7f)
        || !wait(done, 0)
    {
        return None;
    }
    let Fields::Sop {
        dst: Some(Operand::Scalar {
            code: saved,
            dwords: 1,
        }),
        ..
    } = save.fields(false)
    else {
        return None;
    };
    if saved > 105
        || saved == 2
        || !mov(save, scalar(saved, 1), base_vertex)
        || !mov(restore, base_vertex, scalar(saved, 1))
        || zero.name() != Some("s_movk_i32")
        || zero.fields(false)
            != (Fields::Sop {
                dst: Some(base_vertex),
                src: vec![],
                imm: Some(0),
            })
    {
        return None;
    }
    let Fields::Smem {
        data: Some(Operand::Scalar {
            code: first_sgpr,
            dwords: 4,
        }),
        ..
    } = desc.fields(false)
    else {
        return None;
    };
    if first_sgpr > 102
        || (first_sgpr..first_sgpr + 4).contains(&saved)
        || first_sgpr <= 2
        || desc.name() != Some("s_load_dwordx4")
        || desc.fields(false)
            != (Fields::Smem {
                data: Some(scalar(first_sgpr, 4)),
                base: scalar(0, 2),
                offset: 0,
                soffset: scalar(NULL, 1),
                cache: Cache::default(),
            })
    {
        return None;
    }
    let Fields::Sop { dst: None, src, .. } = ret.fields(false) else {
        return None;
    };
    let [
        Operand::Scalar {
            code: return_pair,
            dwords: 2,
        },
    ] = src.as_slice()
    else {
        return None;
    };
    if ret.name() != Some("s_setpc_b64")
        || *return_pair > 104
        || *return_pair % 2 != 0
        || [*return_pair, return_pair + 1]
            .iter()
            .any(|r| *r == saved || *r == 2 || (first_sgpr..first_sgpr + 4).contains(r))
        || ret.offset + 4 != code.len()
    {
        return None;
    }
    let attribute =
        |inst: &Instruction, input: &InputElement<'_>, row, channels, format, opcode| {
            let Fields::Buffer {
                data: Some(Operand::Vector { reg, dwords }),
                ..
            } = inst.fields(false)
            else {
                return None;
            };
            let offset = u16::try_from(input.offset).ok()?;
            if reg < 4
                || u16::from(reg) + u16::from(dwords) > 256
                || (u16::from(reg)..u16::from(reg) + u16::from(dwords))
                    .contains(&u16::from(index_reg))
                || dwords != channels
                || inst.name() != Some(opcode)
                || inst.fields(false)
                    != (Fields::Buffer {
                        data: Some(vector(reg, channels)),
                        addr: vertex_index,
                        rsrc: scalar(first_sgpr, 4),
                        soffset: Operand::Const(128),
                        offset,
                        offen: false,
                        idxen: true,
                        format: Some(format),
                        lds: false,
                        tfe: false,
                        cache: Cache::default(),
                    })
            {
                return None;
            }
            Some(VsInput {
                usage: Usage::Generic,
                row,
                mask: (1 << channels) - 1,
                vgpr: reg,
            })
        };
    // GFX10 unified buffer format IDs for RGB32_FLOAT and RGBA8_UNORM.
    let pos = attribute(rgb, position, 0, 3, 74, "tbuffer_load_format_xyz")?;
    let clr = attribute(rgba, color, 1, 4, 56, "tbuffer_load_format_xyzw")?;
    let p = u16::from(pos.vgpr);
    let c = u16::from(clr.vgpr);
    if p < c + 4 && c < p + 3 {
        return None;
    }
    let scratch = (first_sgpr..first_sgpr + 4)
        .map(Reg::S)
        .chain([
            Reg::V(index_reg),
            Reg::S(saved),
            Reg::S(*return_pair),
            Reg::S(return_pair + 1),
            Reg::Scc,
        ])
        .collect();
    Some(([pos, clr], scratch, *return_pair))
}

fn vertex_program(
    stage: Stage<'_>,
    attributes: &[VsInput; 2],
    scratch: &[Reg],
    return_pair: u8,
) -> Option<NativeProgram> {
    let meta = compact_metadata(stage)?;
    let mut layout = Vec::new();
    let mut used = Vec::new();
    for entry in meta {
        match word(entry, 0)? {
            0x41 if entry[5] == 3 && entry[20] == 4 && entry[21] < 104 => {
                let kind = match entry[4] {
                    0 => ResourceType::Srv,
                    2 => ResourceType::Cbv,
                    _ => return None,
                };
                let slot = entry[22];
                let user_data = entry[21];
                let lower_bound = word(entry, 12)?;
                if !layout
                    .iter()
                    .any(|p: &RootParam| p.slot == slot && p.user_data == user_data)
                {
                    layout.push(RootParam {
                        root: RootType::Table,
                        table_offset_dwords: 0,
                        sgprs: 1,
                        base_register: lower_bound,
                        user_data,
                        slot,
                    });
                }
                used.push(UsedResource {
                    kind,
                    root: RootType::Table,
                    table_offset_dwords: word(entry, 8)?,
                    lower_bound,
                    stride: 0,
                    dwords: 4,
                    user_data,
                    slot,
                });
            }
            0x42 => {} // View declarations. Binding addresses are in the 0x41 entries.
            _ => return None,
        }
    }
    if layout.len() != 1 || used.is_empty() {
        return None;
    }
    let insts = gfx10::decode(stage.program).ok()?;
    let [first, second, call, body @ ..] = insts.as_slice() else {
        return None;
    };
    if [first.name(), second.name(), call.name()]
        != [Some("v_nop"), Some("v_nop"), Some("s_swappc_b64")]
        || call.fields(false)
            != (Fields::Sop {
                dst: Some(scalar(return_pair, 2)),
                src: vec![scalar(return_pair, 2)],
                imm: None,
            })
    {
        return None;
    }
    // The compact packet need not choose a host wave width for this pair.
    // Only accept straight-line vertex code that does not read other lanes.
    for inst in body {
        match (inst.name()?, inst.fields(false)) {
            ("v_add_f32" | "v_fma_f32" | "v_fmac_f32" | "v_mul_legacy_f32", Fields::Valu(v))
                if v.dpp.is_none() && v.sdwa.is_none() => {}
            (
                "exp"
                | "s_endpgm"
                | "s_inst_prefetch"
                | "s_mov_b32"
                | "s_load_dwordx4"
                | "s_buffer_load_dwordx4"
                | "s_buffer_load_dwordx16"
                | "s_waitcnt",
                _,
            ) => {}
            _ => return None,
        }
    }
    let expected = std::array::from_fn(|i| Some(vector(attributes[1].vgpr + i as u8, 1)));
    let mut exports = body.iter().filter_map(|inst| match inst.fields(false) {
        Fields::Exp {
            target,
            src,
            compr: false,
            ..
        } => Some((target, src)),
        _ => None,
    });
    if exports.next().map(|(target, _)| target) != Some(12)
        || exports.next() != Some((32, expected))
        || exports.next().is_some()
    {
        return None;
    }
    let mut code = stage.program.to_vec();
    code[call.offset..call.offset + 4].copy_from_slice(&0xbf80_0000u32.to_le_bytes()); // s_nop 0
    let program = ir::build(&code, false, 256).ok()?;
    let [body] = program.blocks.as_slice() else {
        return None;
    };
    if body.exit != ir::Exit::End || program.inputs.iter().any(|(reg, _)| scratch.contains(reg))
        || body.insts.iter().any(|inst| inst.writes.iter().any(|(reg, _)| matches!(reg, Reg::V(r) if *r >= attributes[1].vgpr && *r - attributes[1].vgpr < 4)))
    {
        return None;
    }
    let outputs = vec![VsOutput {
        usage: Usage::Generic,
        row: 1,
        param: 0,
        fp16: false,
        pack2: false,
    }];
    Some(NativeProgram {
        stage: HwStage::Vs,
        wave64: false,
        vgprs: 256,
        layout,
        used,
        io: StageIo::Vs {
            inputs: attributes.to_vec(),
            outputs,
        },
        code,
    })
}

fn pixel_program(stage: Stage<'_>, input_addr: Option<u32>) -> Option<NativeProgram> {
    let input_addr = single_sample_interpolation(input_addr?)?;
    if !compact_metadata(stage)?.is_empty() {
        return None;
    }
    let mut exported = false;
    let mut interp = [0u8; 2];
    for inst in gfx10::decode(stage.program).ok()? {
        match (inst.name()?, inst.fields(false)) {
            (
                "v_interp_p1_f32" | "v_interp_p2_f32",
                Fields::Vintrp {
                    src: Operand::Vector { reg, dwords: 1 },
                    attr:
                        Operand::Attr {
                            index: 0,
                            chan,
                            high: false,
                        },
                    ..
                },
            ) if reg < 2 => {
                interp[usize::from(reg)] |= 1 << chan;
            }
            (
                "exp",
                Fields::Exp {
                    target: 0,
                    compr: true,
                    done: true,
                    vm: true,
                    ..
                },
            ) if !exported => exported = true,
            (
                "v_nop"
                | "s_nop"
                | "s_inst_prefetch"
                | "s_mov_b32"
                | "v_cvt_pkrtz_f16_f32"
                | "s_endpgm",
                _,
            ) => {}
            _ => return None,
        }
    }
    if !exported || interp != [15, 15] {
        return None;
    }
    let input = PsInput {
        usage: Usage::Generic,
        row: 0,
        mask: 15,
        attr: 0,
        flat: false,
        fp16: false,
        pack2: false,
        row2: 0,
    };
    let io = StageIo::Ps {
        inputs: vec![input],
        input_addr,
        db_shader_control: 0,
        patches: Vec::new(),
    };
    Some(NativeProgram {
        stage: HwStage::Ps,
        wave64: false,
        vgprs: 256,
        layout: Vec::new(),
        used: Vec::new(),
        io,
        code: stage.program.to_vec(),
    })
}

fn single_sample_interpolation(input_addr: u32) -> Option<u32> {
    // Apple's converter rejects sample-frequency SV_Barycentrics. The
    // checked pipeline has one sample at the pixel center. Keep the
    // perspective mode and evaluate at that same position.
    match input_addr {
        1 | 2 => Some(2),
        16 | 32 => Some(32),
        4 | 64 => Some(input_addr),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_sample_fallback_keeps_the_interpolation_family() {
        assert_eq!(single_sample_interpolation(1), Some(2));
        assert_eq!(single_sample_interpolation(16), Some(32));
        assert_eq!(single_sample_interpolation(4), Some(4));
        assert_eq!(single_sample_interpolation(64), Some(64));
        assert_eq!(single_sample_interpolation(3), None);
        assert_eq!(single_sample_interpolation(8), None);
    }

    #[test]
    fn fetch_layout_must_match_the_typed_and_indexed_loads() {
        let input = |semantic, format, offset| InputElement {
            semantic,
            index: 0,
            format,
            slot: 0,
            offset,
            class: 0,
            step_rate: 0,
        };
        let mut inputs = [
            input("POSITION", DXGI_RGB32_FLOAT, 4),
            input("COLOR", DXGI_RGBA8_UNORM, 20),
        ];
        let index = 16u32;
        let descriptor = 20u32;
        let mtbuf = |op: u32, format: u32, offset: u32, dst: u32| {
            [
                0xe800_0000 | format << 19 | op << 16 | 1 << 13 | offset,
                index | dst << 8 | (descriptor / 4) << 16 | 128 << 24,
            ]
        };
        let words = [
            0x25 << 25 | index << 17 | 2, // v_add_nc_u32 v16, s2, v0
            0xbe8a_0302,                  // s_mov_b32 s10, s2
            0xb002_0000,                  // s_movk_i32 s2, 0
            0xf408_0000 | descriptor << 6,
            125 << 25,   // s_load_dwordx4 s[20:23], s[0:1], null
            0xbf8c_007f, // wait for the descriptor
        ]
        .into_iter()
        .chain(mtbuf(2, 74, 4, 20))
        .chain(mtbuf(3, 56, 20, 24))
        .chain([
            0xbe82_030a, // restore s2
            0xbf8c_0000, // wait for both attribute loads
            0xbe80_2006, // s_setpc_b64 s[6:7]
        ]);
        let mut code: Vec<u8> = words.flat_map(u32::to_le_bytes).collect();
        let (attrs, scratch, pair) = parse_fetch(&code, &inputs).expect("recognized fetch");
        assert_eq!(attrs.map(|a| (a.vgpr, a.mask)), [(20, 7), (24, 15)]);
        assert!(scratch.contains(&Reg::V(index as u8)));
        assert_eq!(pair, 6);
        inputs[1].offset = 16;
        assert!(parse_fetch(&code, &inputs).is_none());
        inputs[1].offset = 20;
        code[6 * 4 + 1] &= !(1 << 5); // clear IDXEN on the first load
        assert!(parse_fetch(&code, &inputs).is_none());
    }
}
