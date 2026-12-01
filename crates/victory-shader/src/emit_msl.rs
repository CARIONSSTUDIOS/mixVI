//! Direct RDNA 2 -> Metal Shading Language (MSL 3.2) compute compiler prototype
//! (`AGE-20`, gated behind `VICTORY_METAL_DIRECT_MSL=1`).
//!
//! Bypasses the double-translation path (`RDNA 2 -> DXIL -> libmetalirconverter -> AIR`)
//! for supported wave32 compute shaders while matching the Metal backend's exact
//! `K_DISPATCH` binding ABI (`res_heap [[buffer(0)]]`, `smp_heap [[buffer(1)]]`,
//! `tlab [[buffer(2)]]`). Any unsupported instruction or construct returns `None`
//! so the caller transparently falls back to DXIL + `libmetalirconverter`.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use crate::emit::UserData;
use crate::gfx10::{Fields, NULL, Operand, Valu};
use crate::io::{Input, Io};
use crate::ir::{EXEC, Exit, Inst, Program, Reg, VCC, Value};
use crate::native::{HwStage, NativeProgram, RootType, StageIo};
use crate::resource::{Address, Resources, Role, Site, Source};
use crate::structure::{Atom, Bool, Structured};

/// A directly emitted MSL compute shader ready for `[MTLDevice newLibraryWithSource:]`.
#[derive(Debug, Clone)]
pub struct MslShader {
    pub source: String,
    pub entry: &'static str,
    pub threads: [u32; 3],
    pub user_data: Vec<UserData>,
    pub heap: bool,
    pub heap_writes: bool,
}

/// Attempt to directly emit Metal 3.2 MSL for a wave32 RDNA 2 compute shader.
/// Returns `None` if any instruction, descriptor form, or control-flow construct
/// is outside the verified direct-MSL subset (caller falls back to DXIL).
pub fn try_emit_compute(
    native: &NativeProgram,
    p: &Program,
    st: &Structured,
    io: &Io,
    res: &Resources,
) -> Option<MslShader> {
    if native.stage != HwStage::Cs || native.wave64 || p.blocks.is_empty() {
        return None;
    }
    let StageIo::Cs(cs_io) = &native.io else {
        return None;
    };
    let threads = [
        cs_io.threads[0].max(1),
        cs_io.threads[1].max(1),
        cs_io.threads[2].max(1),
    ];

    let mut em = MslEmitter::new(native, p, st, io, res, threads)?;
    em.emit_program()?;
    let user_data = std::mem::take(&mut em.user_data);
    let heap = em.heap;
    let heap_writes = em.heap_writes;
    Some(MslShader {
        source: em.finish(),
        entry: "cs_main",
        threads,
        user_data,
        heap,
        heap_writes,
    })
}

struct MslEmitter<'a> {
    native: &'a NativeProgram,
    p: &'a Program,
    st: &'a Structured,
    io: &'a Io,
    threads: [u32; 3],
    /// SSA Value -> UserData index in `tlab`.
    param_tlab: HashMap<Value, u32>,
    user_data: Vec<UserData>,
    /// Site -> descriptor lookup info.
    descs: HashMap<Site, &'a Source>,
    /// Site -> scalar address.
    scalars: HashMap<Site, Address>,
    /// Sites whose scalar load is consumed solely as a descriptor table load.
    desc_loads: HashSet<Site>,
    /// All SSA values declared as `uint`.
    uint_vals: HashSet<Value>,
    /// All SSA values declared as `bool` (SCC / wave32 lane masks).
    bool_vals: HashSet<Value>,
    /// Whether LDS (`ds_read`/`ds_write`) is used.
    uses_lds: bool,
    heap: bool,
    heap_writes: bool,
    body: String,
    tmp_id: u32,
}

impl<'a> MslEmitter<'a> {
    fn new(
        native: &'a NativeProgram,
        p: &'a Program,
        st: &'a Structured,
        io: &'a Io,
        res: &'a Resources,
        threads: [u32; 3],
    ) -> Option<Self> {
        let mut user_data = Vec::new();
        let mut param_tlab = HashMap::new();
        // Map every root-constant or table-pointer user SGPR to its slot in `tlab`
        // matching `victory_shader::emit`'s `UserData` layout.
        let mut sorted_params = res.params.clone();
        sorted_params.sort_by_key(|&(_, pi, dw)| {
            let rp = &native.layout[pi];
            (rp.slot, rp.user_data, dw)
        });
        for (val, pi, dw) in sorted_params {
            let rp = native.layout.get(pi)?;
            match rp.root {
                RootType::Constants | RootType::Table | RootType::ResourceHeap | RootType::SamplerHeap => {
                    let idx = u32::from(rp.user_data) + dw;
                    if !user_data
                        .iter()
                        .any(|u: &UserData| u.index == idx && u.slot == rp.slot && u.root == rp.root && u.dword == dw)
                    {
                        user_data.push(UserData {
                            index: idx,
                            slot: rp.slot,
                            root: rp.root,
                            dword: dw,
                        });
                    }
                    param_tlab.insert(val, idx);
                }
                _ => return None,
            }
        }

        let mut descs = HashMap::new();
        let mut desc_loads = HashSet::new();
        for d in &res.descriptors {
            if d.role != Role::Resource {
                return None;
            }
            match &d.source {
                Source::Loaded { load, .. } => {
                    desc_loads.insert(*load);
                    descs.insert(d.site, &d.source);
                }
                _ => return None,
            }
        }

        let mut scalars = HashMap::new();
        for &(site, addr) in &res.scalar {
            scalars.insert(site, addr);
        }

        let mut uint_vals = HashSet::new();
        let mut bool_vals = HashSet::new();
        for &(reg, v) in &p.inputs {
            match reg {
                Reg::Scc | Reg::S(VCC) | Reg::S(EXEC) => {
                    bool_vals.insert(v);
                }
                _ => {
                    uint_vals.insert(v);
                }
            }
        }
        for b in &p.blocks {
            for phi in &b.phis {
                match phi.reg {
                    Reg::Scc | Reg::S(VCC) | Reg::S(EXEC) => {
                        bool_vals.insert(phi.value);
                    }
                    _ => {
                        uint_vals.insert(phi.value);
                    }
                }
            }
            for inst in &b.insts {
                for &(reg, v) in &inst.writes {
                    match reg {
                        Reg::Scc | Reg::S(VCC) | Reg::S(EXEC) => {
                            bool_vals.insert(v);
                        }
                        _ => {
                            uint_vals.insert(v);
                        }
                    }
                }
            }
        }

        Some(Self {
            native,
            p,
            st,
            io,
            threads,
            param_tlab,
            user_data,
            descs,
            scalars,
            desc_loads,
            uint_vals,
            bool_vals,
            uses_lds: false,
            heap: false,
            heap_writes: false,
            body: String::with_capacity(2048),
            tmp_id: 0,
        })
    }

    fn next_tmp(&mut self) -> u32 {
        let id = self.tmp_id;
        self.tmp_id += 1;
        id
    }

    fn emit_program(&mut self) -> Option<()> {
        // Initialize hardware inputs and user data SGPRs.
        let mut input_map: HashMap<Value, Input> = HashMap::new();
        for &(v, inp) in &self.io.inputs {
            input_map.insert(v, inp);
        }
        for &(reg, val) in &self.p.inputs {
            if matches!(reg, Reg::S(EXEC)) {
                let _ = writeln!(self.body, "    b{} = true;", val.0);
                continue;
            }
            if matches!(reg, Reg::Scc | Reg::S(VCC)) {
                let _ = writeln!(self.body, "    b{} = false;", val.0);
                continue;
            }
            if let Some(&tlab_idx) = self.param_tlab.get(&val) {
                let _ = writeln!(self.body, "    v{} = tlab[{}u];", val.0, tlab_idx);
            } else if let Some(&inp) = input_map.get(&val) {
                let expr = match inp {
                    Input::ThreadIdInGroup(0) => "_tid.x",
                    Input::ThreadIdInGroup(1) => "_tid.y",
                    Input::ThreadIdInGroup(2) => "_tid.z",
                    Input::GroupId(0) => "_gid.x",
                    Input::GroupId(1) => "_gid.y",
                    Input::GroupId(2) => "_gid.z",
                    _ => return None,
                };
                let _ = writeln!(self.body, "    v{} = {};", val.0, expr);
            } else {
                let _ = writeln!(self.body, "    v{} = 0u;", val.0);
            }
        }

        if self.p.blocks.len() == 1 {
            self.emit_block(0, "    ")?;
            return Some(());
        }

        // Multi-block structured CFG via clean switch state machine.
        self.body.push_str("    uint _bb = 0u;\n    while (true) {\n        switch (_bb) {\n");
        for bi in 0..self.p.blocks.len() {
            let _ = writeln!(self.body, "        case {}u: {{", bi);
            self.emit_block(bi, "            ")?;
            let exit = self.p.blocks[bi].exit;
            match exit {
                Exit::End => {
                    self.body.push_str("            return;\n");
                }
                Exit::Jump(target) => {
                    self.emit_phi_moves(bi, target, "            ")?;
                    let _ = writeln!(self.body, "            _bb = {}u; break;", target);
                }
                Exit::Branch { taken, not_taken } => {
                    let cond = self.branch_cond(bi)?;
                    let _ = writeln!(self.body, "            if ({}) {{", cond);
                    self.emit_phi_moves(bi, taken, "                ")?;
                    let _ = writeln!(self.body, "                _bb = {}u;", taken);
                    self.body.push_str("            } else {\n");
                    self.emit_phi_moves(bi, not_taken, "                ")?;
                    let _ = writeln!(self.body, "                _bb = {}u;", not_taken);
                    self.body.push_str("            }\n            break;\n");
                }
                Exit::Indirect => return None,
            }
            self.body.push_str("        }\n");
        }
        self.body.push_str("        default: return;\n        }\n    }\n");
        Some(())
    }

    fn emit_phi_moves(&mut self, from: usize, to: usize, ind: &str) -> Option<()> {
        let target = &self.p.blocks[to];
        let pred_idx = target.preds.iter().position(|&b| b == from)?;
        if target.phis.is_empty() {
            return Some(());
        }
        // Snapshot phi sources into temps first to handle parallel swaps cleanly.
        let mut moves = Vec::with_capacity(target.phis.len());
        for phi in &target.phis {
            let src = phi.args[pred_idx];
            let tid = self.next_tmp();
            let is_bool = self.bool_vals.contains(&phi.value);
            if is_bool {
                let s = self.read_bool_val(src)?;
                let _ = writeln!(self.body, "{ind}bool _phi{tid} = {s};");
            } else {
                let _ = writeln!(self.body, "{ind}uint _phi{tid} = v{};", src.0);
            }
            moves.push((phi.value, tid, is_bool));
        }
        for (dst, tid, is_bool) in moves {
            if is_bool {
                let _ = writeln!(self.body, "{ind}b{} = _phi{tid};", dst.0);
            } else {
                let _ = writeln!(self.body, "{ind}v{} = _phi{tid};", dst.0);
            }
        }
        Some(())
    }

    fn branch_cond(&self, bi: usize) -> Option<String> {
        let inst = self.p.blocks[bi].insts.last()?;
        match inst.name() {
            "s_cbranch_scc0" => {
                let v = inst.read(Reg::Scc)?;
                Some(format!("(!b{})", v.0))
            }
            "s_cbranch_scc1" => {
                let v = inst.read(Reg::Scc)?;
                Some(format!("b{}", v.0))
            }
            "s_cbranch_vccz" => {
                let v = inst.read(Reg::S(VCC))?;
                Some(format!("(!b{})", v.0))
            }
            "s_cbranch_vccnz" => {
                let v = inst.read(Reg::S(VCC))?;
                Some(format!("b{}", v.0))
            }
            "s_cbranch_execz" => {
                let v = inst.read(Reg::S(EXEC))?;
                Some(format!("(!b{})", v.0))
            }
            "s_cbranch_execnz" => {
                let v = inst.read(Reg::S(EXEC))?;
                Some(format!("b{}", v.0))
            }
            _ => None,
        }
    }

    fn emit_block(&mut self, bi: usize, ind: &str) -> Option<()> {
        let n = self.p.blocks[bi].insts.len();
        for ii in 0..n {
            let inst = &self.p.blocks[bi].insts[ii];
            let site = (bi, ii);
            if self.desc_loads.contains(&site) {
                // Descriptor load from heap table is resolved directly at buffer op sites.
                continue;
            }
            let guard = self.st.guards.get(bi).and_then(|g| g.get(ii)).copied().flatten();
            let guard_expr = match guard {
                Some(b) => Some(self.emit_bool(b)?),
                None => None,
            };
            self.emit_inst(site, inst, guard_expr.as_deref(), ind)?;
        }
        Some(())
    }

    fn emit_bool(&self, b: Bool) -> Option<String> {
        if b == Bool::FALSE {
            return Some("false".to_string());
        }
        if b == Bool::TRUE {
            return Some("true".to_string());
        }
        let mut memo = HashMap::new();
        self.emit_bool_rec(b, &mut memo)
    }

    fn emit_bool_rec(&self, b: Bool, memo: &mut HashMap<Bool, String>) -> Option<String> {
        if b == Bool::FALSE {
            return Some("false".to_string());
        }
        if b == Bool::TRUE {
            return Some("true".to_string());
        }
        if let Some(s) = memo.get(&b) {
            return Some(s.clone());
        }
        let (atom, lo, hi) = self.st.bools.node(b)?;
        let var = match atom {
            Atom::Lane(v) | Atom::Uniform(v) | Atom::Phi(v) => self.read_bool_val(v)?,
            Atom::Constant(mask) => format!("((({mask:#x}ul >> _lane) & 1ul) != 0ul)"),
            Atom::Quad(_) | Atom::Opaque(_) => return None,
        };
        let res = if lo == Bool::FALSE && hi == Bool::TRUE {
            var
        } else if lo == Bool::TRUE && hi == Bool::FALSE {
            format!("(!{var})")
        } else if hi == Bool::TRUE {
            let l = self.emit_bool_rec(lo, memo)?;
            format!("({var} || {l})")
        } else if lo == Bool::FALSE {
            let h = self.emit_bool_rec(hi, memo)?;
            format!("({var} && {h})")
        } else if hi == Bool::FALSE {
            let l = self.emit_bool_rec(lo, memo)?;
            format!("((!{var}) && {l})")
        } else if lo == Bool::TRUE {
            let h = self.emit_bool_rec(hi, memo)?;
            format!("((!{var}) || {h})")
        } else {
            let h = self.emit_bool_rec(hi, memo)?;
            let l = self.emit_bool_rec(lo, memo)?;
            format!("({var} ? {h} : {l})")
        };
        memo.insert(b, res.clone());
        Some(res)
    }

    fn read_bool_val(&self, v: Value) -> Option<String> {
        if self.bool_vals.contains(&v) {
            Some(format!("b{}", v.0))
        } else if self.uint_vals.contains(&v) {
            Some(format!("(v{} != 0u)", v.0))
        } else {
            None
        }
    }

    fn read_u32_op(&self, inst: &Inst, op: &Operand) -> Option<String> {
        match *op {
            Operand::Scalar { code, .. } => {
                if code == NULL {
                    return Some("0u".to_string());
                }
                let v = inst.read(Reg::S(code))?;
                if self.bool_vals.contains(&v) {
                    Some(format!("(b{} ? 1u : 0u)", v.0))
                } else {
                    Some(format!("v{}", v.0))
                }
            }
            Operand::Vector { reg, .. } => {
                let v = inst.read(Reg::V(reg))?;
                Some(format!("v{}", v.0))
            }
            Operand::Const(c) => inline_const_u32(c).map(|k| format!("{k:#x}u")),
            Operand::Literal(k) => Some(format!("{k:#x}u")),
            Operand::Attr { .. } => None,
        }
    }

    fn read_f32_op(&self, inst: &Inst, op: &Operand, v: &Valu, idx: usize) -> Option<String> {
        let raw = self.read_u32_op(inst, op)?;
        let mut expr = format!("as_type<float>({raw})");
        if (v.abs & (1u8 << idx)) != 0 {
            expr = format!("fabs({expr})");
        }
        if (v.neg & (1u8 << idx)) != 0 {
            expr = format!("(-({expr}))");
        }
        Some(expr)
    }

    fn apply_f32_out(&self, mut expr: String, v: &Valu) -> String {
        match v.omod {
            1 => expr = format!("(({expr}) * 2.0f)"),
            2 => expr = format!("(({expr}) * 4.0f)"),
            3 => expr = format!("(({expr}) * 0.5f)"),
            _ => {}
        }
        if v.clamp {
            expr = format!("saturate({expr})");
        }
        format!("as_type<uint>(float({expr}))")
    }

    fn write_vgpr(&mut self, inst: &Inst, reg: u8, expr: &str, guard: Option<&str>, ind: &str) -> Option<()> {
        let dst = inst.write(Reg::V(reg))?;
        if let Some(g) = guard {
            let old = inst.read(Reg::V(reg)).map(|v| format!("v{}", v.0)).unwrap_or_else(|| "0u".to_string());
            let _ = writeln!(self.body, "{ind}v{} = ({g}) ? ({expr}) : {old};", dst.0);
        } else {
            let _ = writeln!(self.body, "{ind}v{} = {expr};", dst.0);
        }
        Some(())
    }

    fn resolve_buffer_entry(&self, site: Site) -> Option<String> {
        let src = self.descs.get(&site)?;
        let Source::Loaded { load, first } = src else {
            return None;
        };
        let addr = self.scalars.get(load)?;
        let rp = self.native.layout.get(addr.param)?;
        if !matches!(rp.root, RootType::Table | RootType::ResourceHeap) {
            return None;
        }
        let li = &self.p.blocks[load.0].insts[load.1];
        let Fields::Smem { base, offset, soffset, .. } = &li.fields else {
            return None;
        };
        let Operand::Scalar { code, .. } = *base else {
            return None;
        };
        let bv = li.read(Reg::S(code))?;
        let k = (*offset as u32).wrapping_add(4 * u32::from(*first));
        let mut expr = format!("(v{} + {k}u)", bv.0);
        if !matches!(soffset, Operand::Scalar { code: NULL, .. }) {
            let so = self.read_u32_op(li, soffset)?;
            expr = format!("({expr} + {so})");
        }
        Some(format!("res_heap[({expr}) >> 5u]"))
    }

    fn emit_inst(&mut self, site: Site, inst: &Inst, guard: Option<&str>, ind: &str) -> Option<()> {
        let name = inst.name();
        match &inst.fields {
            Fields::Sopp { .. } => match name {
                "s_endpgm" | "s_branch" | "s_cbranch_scc0" | "s_cbranch_scc1" | "s_cbranch_vccz"
                | "s_cbranch_vccnz" | "s_cbranch_execz" | "s_cbranch_execnz" => Some(()),
                "s_barrier" => {
                    let _ = writeln!(self.body, "{ind}threadgroup_barrier(mem_flags::mem_threadgroup);");
                    Some(())
                }
                _ => None,
            },
            Fields::Sop { dst, src, imm } => self.emit_sop(inst, name, *dst, src, *imm, ind),
            Fields::Valu(v) => self.emit_valu(inst, name, v, guard, ind),
            Fields::Buffer { data, addr, soffset, offset, offen, idxen, format, lds, tfe, cache, .. } => {
                if format.is_some() || *lds || *tfe || *idxen {
                    return None;
                }
                self.emit_buffer(site, inst, name, *data, *addr, *soffset, *offset, *offen, cache.glc, guard, ind)
            }
            Fields::Ds { dst, addr, data, offset0, offset1, gds } => {
                if *gds {
                    return None;
                }
                self.emit_ds(inst, name, *dst, *addr, data, *offset0, *offset1, guard, ind)
            }
            Fields::Smem { data, offset, soffset, .. } => {
                if !matches!(name, "s_buffer_load_dword" | "s_buffer_load_dwordx2" | "s_buffer_load_dwordx4") {
                    return None;
                }
                self.emit_s_buffer_load(site, inst, name, *data, *offset, *soffset, ind)
            }
            Fields::Image { data, addr, dmask, dim, a16, d16, tfe, lwe, .. } => {
                // Support 2D (dim == 1) unorm/int coordinate image_load & image_store.
                if *dim != 1 || *a16 || *d16 || *tfe || *lwe {
                    return None;
                }
                self.emit_image(site, inst, name, *data, addr, *dmask, guard, ind)
            }
            _ => None,
        }
    }

    fn emit_sop(
        &mut self,
        inst: &Inst,
        name: &str,
        dst: Option<Operand>,
        src: &[Operand],
        imm: Option<u16>,
        ind: &str,
    ) -> Option<()> {
        let write_s = |body: &mut String, inst: &Inst, dst: Option<Operand>, expr: &str| -> Option<()> {
            let Operand::Scalar { code, .. } = dst? else {
                return None;
            };
            let d = inst.write(Reg::S(code))?;
            if matches!(code, VCC | EXEC) {
                let _ = writeln!(body, "{ind}b{} = (({expr}) != 0u);", d.0);
            } else {
                let _ = writeln!(body, "{ind}v{} = {expr};", d.0);
            }
            Some(())
        };
        let write_scc = |body: &mut String, inst: &Inst, expr: &str| {
            if let Some(scc) = inst.write(Reg::Scc) {
                let _ = writeln!(body, "{ind}b{} = ({expr});", scc.0);
            }
        };

        match name {
            "s_mov_b32" => {
                let a = self.read_u32_op(inst, src.first()?)?;
                write_s(&mut self.body, inst, dst, &a)?;
            }
            "s_movk_i32" => {
                let k = (imm? as i16) as i32 as u32;
                write_s(&mut self.body, inst, dst, &format!("{k:#x}u"))?;
            }
            "s_not_b32" => {
                let a = self.read_u32_op(inst, src.first()?)?;
                write_s(&mut self.body, inst, dst, &format!("(~({a}))"))?;
                if let Some(Operand::Scalar { code, .. }) = dst {
                    if let Some(d) = inst.write(Reg::S(code)) {
                        write_scc(&mut self.body, inst, &format!("v{} != 0u", d.0));
                    }
                }
            }
            "s_add_u32" | "s_add_i32" => {
                let a = self.read_u32_op(inst, src.first()?)?;
                let b = self.read_u32_op(inst, src.get(1)?)?;
                write_s(&mut self.body, inst, dst, &format!("(({a}) + ({b}))"))?;
                if name == "s_add_u32" {
                    write_scc(&mut self.body, inst, &format!("(ulong({a}) + ulong({b})) > 0xfffffffful"));
                } else {
                    write_scc(&mut self.body, inst, "false");
                }
            }
            "s_sub_u32" | "s_sub_i32" => {
                let a = self.read_u32_op(inst, src.first()?)?;
                let b = self.read_u32_op(inst, src.get(1)?)?;
                write_s(&mut self.body, inst, dst, &format!("(({a}) - ({b}))"))?;
                if name == "s_sub_u32" {
                    write_scc(&mut self.body, inst, &format!("({b}) > ({a})"));
                } else {
                    write_scc(&mut self.body, inst, "false");
                }
            }
            "s_mul_i32" => {
                let a = self.read_u32_op(inst, src.first()?)?;
                let b = self.read_u32_op(inst, src.get(1)?)?;
                write_s(&mut self.body, inst, dst, &format!("uint(int({a}) * int({b}))"))?;
            }
            "s_and_b32" | "s_or_b32" | "s_xor_b32" | "s_andn2_b32" | "s_orn2_b32" => {
                let a = self.read_u32_op(inst, src.first()?)?;
                let b = self.read_u32_op(inst, src.get(1)?)?;
                let expr = match name {
                    "s_and_b32" => format!("(({a}) & ({b}))"),
                    "s_or_b32" => format!("(({a}) | ({b}))"),
                    "s_xor_b32" => format!("(({a}) ^ ({b}))"),
                    "s_andn2_b32" => format!("(({a}) & (~({b})))"),
                    _ => format!("(({a}) | (~({b})))"),
                };
                write_s(&mut self.body, inst, dst, &expr)?;
                if let Some(Operand::Scalar { code, .. }) = dst {
                    if let Some(d) = inst.write(Reg::S(code)) {
                        write_scc(&mut self.body, inst, &format!("v{} != 0u", d.0));
                    }
                }
            }
            "s_bcnt1_i32_b32" => {
                let a = self.read_u32_op(inst, src.first()?)?;
                write_s(&mut self.body, inst, dst, &format!("popcount({a})"))?;
                if let Some(Operand::Scalar { code, .. }) = dst {
                    if let Some(d) = inst.write(Reg::S(code)) {
                        write_scc(&mut self.body, inst, &format!("v{} != 0u", d.0));
                    }
                }
            }
            "s_lshl_b32" | "s_lshr_b32" | "s_ashr_i32" => {
                let a = self.read_u32_op(inst, src.first()?)?;
                let b = self.read_u32_op(inst, src.get(1)?)?;
                let expr = match name {
                    "s_lshl_b32" => format!("(({a}) << (({b}) & 31u))"),
                    "s_lshr_b32" => format!("(({a}) >> (({b}) & 31u))"),
                    _ => format!("uint(int({a}) >> (({b}) & 31u))"),
                };
                write_s(&mut self.body, inst, dst, &expr)?;
                if let Some(Operand::Scalar { code, .. }) = dst {
                    if let Some(d) = inst.write(Reg::S(code)) {
                        write_scc(&mut self.body, inst, &format!("v{} != 0u", d.0));
                    }
                }
            }
            "s_min_u32" | "s_max_u32" | "s_min_i32" | "s_max_i32" => {
                let a = self.read_u32_op(inst, src.first()?)?;
                let b = self.read_u32_op(inst, src.get(1)?)?;
                let (expr, scc_e) = match name {
                    "s_min_u32" => (format!("min({a}, {b})"), format!("({a}) < ({b})")),
                    "s_max_u32" => (format!("max({a}, {b})"), format!("({a}) > ({b})")),
                    "s_min_i32" => (format!("uint(min(int({a}), int({b})))"), format!("int({a}) < int({b})")),
                    _ => (format!("uint(max(int({a}), int({b})))"), format!("int({a}) > int({b})")),
                };
                write_s(&mut self.body, inst, dst, &expr)?;
                write_scc(&mut self.body, inst, &scc_e);
            }
            "s_cmp_eq_u32" | "s_cmp_lg_u32" | "s_cmp_lt_u32" | "s_cmp_le_u32" | "s_cmp_gt_u32" | "s_cmp_ge_u32"
            | "s_cmp_eq_i32" | "s_cmp_lg_i32" | "s_cmp_lt_i32" | "s_cmp_le_i32" | "s_cmp_gt_i32" | "s_cmp_ge_i32" => {
                let a = self.read_u32_op(inst, src.first()?)?;
                let b = self.read_u32_op(inst, src.get(1)?)?;
                let signed = name.ends_with("_i32");
                let (la, lb) = if signed {
                    (format!("int({a})"), format!("int({b})"))
                } else {
                    (a, b)
                };
                let cmp = if name.contains("_eq_") {
                    "=="
                } else if name.contains("_lg_") {
                    "!="
                } else if name.contains("_lt_") {
                    "<"
                } else if name.contains("_le_") {
                    "<="
                } else if name.contains("_gt_") {
                    ">"
                } else {
                    ">="
                };
                write_scc(&mut self.body, inst, &format!("({la}) {cmp} ({lb})"));
            }
            "s_cselect_b32" => {
                let a = self.read_u32_op(inst, src.first()?)?;
                let b = self.read_u32_op(inst, src.get(1)?)?;
                let scc = inst.read(Reg::Scc)?;
                write_s(&mut self.body, inst, dst, &format!("(b{} ? ({a}) : ({b}))", scc.0))?;
            }
            "s_and_saveexec_b32" => {
                let s0 = match src.first()? {
                    Operand::Scalar { code, .. } => {
                        let v = inst.read(Reg::S(*code))?;
                        self.read_bool_val(v)?
                    }
                    _ => return None,
                };
                let old_exec = inst.read(Reg::S(EXEC))?;
                if let Some(Operand::Scalar { code, .. }) = dst {
                    let d = inst.write(Reg::S(code))?;
                    if self.bool_vals.contains(&d) {
                        let _ = writeln!(self.body, "{ind}b{} = b{};", d.0, old_exec.0);
                    } else {
                        let _ = writeln!(self.body, "{ind}v{} = b{} ? 1u : 0u;", d.0, old_exec.0);
                    }
                }
                if let Some(new_exec) = inst.write(Reg::S(EXEC)) {
                    let _ = writeln!(self.body, "{ind}b{} = (b{} && {s0});", new_exec.0, old_exec.0);
                    write_scc(&mut self.body, inst, &format!("b{}", new_exec.0));
                }
            }
            _ => return None,
        }
        Some(())
    }

    fn read_half2_op(&self, inst: &Inst, op: &Operand, v: &Valu, idx: usize) -> Option<String> {
        let raw = self.read_u32_op(inst, op)?;
        let bit = 1u8 << idx;
        let lo_hi = (v.opsel & bit) != 0;
        let hi_hi = (v.opsel_hi & bit) != 0;
        let neg_lo = (v.neg & bit) != 0;
        let neg_hi = (v.neg_hi & bit) != 0;
        let mut expr = if !lo_hi && hi_hi {
            format!("as_type<half2>({raw})")
        } else {
            let lx = if lo_hi { "y" } else { "x" };
            let hx = if hi_hi { "y" } else { "x" };
            format!("half2(as_type<half2>({raw}).{lx}, as_type<half2>({raw}).{hx})")
        };
        if neg_lo && neg_hi {
            expr = format!("(-({expr}))");
        } else if neg_lo || neg_hi {
            let sl = if neg_lo { "-1.0h" } else { "1.0h" };
            let sh = if neg_hi { "-1.0h" } else { "1.0h" };
            expr = format!("(({expr}) * half2({sl}, {sh}))");
        }
        Some(expr)
    }

    fn emit_valu(&mut self, inst: &Inst, name: &str, v: &Valu, guard: Option<&str>, ind: &str) -> Option<()> {
        if v.sdwa.is_some() || v.dpp.is_some() || v.carry.is_some() {
            return None;
        }
        // Wave broadcast: `v_readfirstlane_b32 sdst, vsrc`
        if name == "v_readfirstlane_b32" {
            let Operand::Scalar { code, .. } = v.dst? else {
                return None;
            };
            let d = inst.write(Reg::S(code))?;
            let a = self.read_u32_op(inst, v.src.first()?)?;
            let _ = writeln!(self.body, "{ind}v{} = simd_broadcast_first({a});", d.0);
            return Some(());
        }
        // Native Apple Silicon packed FP16 (`half2`) VOP3P arithmetic!
        if matches!(
            name,
            "v_pk_add_f16" | "v_pk_mul_f16" | "v_pk_fma_f16" | "v_pk_min_f16" | "v_pk_max_f16"
        ) {
            let Operand::Vector { reg: dst_reg, .. } = v.dst? else {
                return None;
            };
            let a = self.read_half2_op(inst, v.src.first()?, v, 0)?;
            let b = self.read_half2_op(inst, v.src.get(1)?, v, 1)?;
            let mut res = match name {
                "v_pk_add_f16" => format!("({a} + {b})"),
                "v_pk_mul_f16" => format!("({a} * {b})"),
                "v_pk_min_f16" => format!("fmin({a}, {b})"),
                "v_pk_max_f16" => format!("fmax({a}, {b})"),
                "v_pk_fma_f16" => {
                    let c = self.read_half2_op(inst, v.src.get(2)?, v, 2)?;
                    format!("fma({a}, {b}, {c})")
                }
                _ => return None,
            };
            if v.clamp {
                res = format!("saturate({res})");
            }
            let expr = format!("as_type<uint>(half2({res}))");
            return self.write_vgpr(inst, dst_reg, &expr, guard, ind);
        }
        if v.opsel != 0 || v.opsel_hi != 0 {
            return None;
        }
        // Vector compares write a per-lane boolean (wave32 VCC or arbitrary SGPR).
        if name.starts_with("v_cmp_") {
            let a_op = v.src.first()?;
            let b_op = v.src.get(1)?;
            let cond = if name.ends_with("_f32") {
                let a = self.read_f32_op(inst, a_op, v, 0)?;
                let b = self.read_f32_op(inst, b_op, v, 1)?;
                match name {
                    "v_cmp_eq_f32" => format!("({a} == {b})"),
                    "v_cmp_neq_f32" | "v_cmp_lg_f32" => format!("({a} != {b})"),
                    "v_cmp_lt_f32" => format!("({a} < {b})"),
                    "v_cmp_le_f32" => format!("({a} <= {b})"),
                    "v_cmp_gt_f32" => format!("({a} > {b})"),
                    "v_cmp_ge_f32" => format!("({a} >= {b})"),
                    _ => return None,
                }
            } else if name.ends_with("_u32") || name.ends_with("_i32") {
                let a = self.read_u32_op(inst, a_op)?;
                let b = self.read_u32_op(inst, b_op)?;
                let signed = name.ends_with("_i32");
                let (la, lb) = if signed {
                    (format!("int({a})"), format!("int({b})"))
                } else {
                    (a, b)
                };
                let cmp = if name.contains("_eq_") {
                    "=="
                } else if name.contains("_ne_") || name.contains("_lg_") {
                    "!="
                } else if name.contains("_lt_") {
                    "<"
                } else if name.contains("_le_") {
                    "<="
                } else if name.contains("_gt_") {
                    ">"
                } else if name.contains("_ge_") {
                    ">="
                } else {
                    return None;
                };
                format!("({la} {cmp} {lb})")
            } else {
                return None;
            };
            let Operand::Scalar { code, .. } = v.dst? else {
                return None;
            };
            let d = inst.write(Reg::S(code))?;
            let gated = match guard {
                Some(g) => format!("(({g}) && {cond})"),
                None => cond,
            };
            if self.bool_vals.contains(&d) {
                let _ = writeln!(self.body, "{ind}b{} = {gated};", d.0);
            } else {
                let _ = writeln!(self.body, "{ind}v{} = ({gated}) ? 1u : 0u;", d.0);
            }
            return Some(());
        }

        let Operand::Vector { reg: dst_reg, .. } = v.dst? else {
            return None;
        };

        let expr = match name {
            "v_mov_b32" => self.read_u32_op(inst, v.src.first()?)?,
            "v_add_nc_u32" => {
                let a = self.read_u32_op(inst, v.src.first()?)?;
                let b = self.read_u32_op(inst, v.src.get(1)?)?;
                format!("(({a}) + ({b}))")
            }
            "v_sub_nc_u32" => {
                let a = self.read_u32_op(inst, v.src.first()?)?;
                let b = self.read_u32_op(inst, v.src.get(1)?)?;
                format!("(({a}) - ({b}))")
            }
            "v_subrev_nc_u32" => {
                let a = self.read_u32_op(inst, v.src.first()?)?;
                let b = self.read_u32_op(inst, v.src.get(1)?)?;
                format!("(({b}) - ({a}))")
            }
            "v_mul_lo_u32" => {
                let a = self.read_u32_op(inst, v.src.first()?)?;
                let b = self.read_u32_op(inst, v.src.get(1)?)?;
                format!("(({a}) * ({b}))")
            }
            "v_mul_u32_u24" => {
                let a = self.read_u32_op(inst, v.src.first()?)?;
                let b = self.read_u32_op(inst, v.src.get(1)?)?;
                format!("((({a}) & 0xffffffu) * (({b}) & 0xffffffu))")
            }
            "v_mad_u32_u24" => {
                let a = self.read_u32_op(inst, v.src.first()?)?;
                let b = self.read_u32_op(inst, v.src.get(1)?)?;
                let c = self.read_u32_op(inst, v.src.get(2)?)?;
                format!("(((({a}) & 0xffffffu) * (({b}) & 0xffffffu)) + ({c}))")
            }
            "v_and_b32" => {
                let a = self.read_u32_op(inst, v.src.first()?)?;
                let b = self.read_u32_op(inst, v.src.get(1)?)?;
                format!("(({a}) & ({b}))")
            }
            "v_or_b32" => {
                let a = self.read_u32_op(inst, v.src.first()?)?;
                let b = self.read_u32_op(inst, v.src.get(1)?)?;
                format!("(({a}) | ({b}))")
            }
            "v_xor_b32" => {
                let a = self.read_u32_op(inst, v.src.first()?)?;
                let b = self.read_u32_op(inst, v.src.get(1)?)?;
                format!("(({a}) ^ ({b}))")
            }
            "v_not_b32" => {
                let a = self.read_u32_op(inst, v.src.first()?)?;
                format!("(~({a}))")
            }
            "v_lshlrev_b32" => {
                let a = self.read_u32_op(inst, v.src.first()?)?;
                let b = self.read_u32_op(inst, v.src.get(1)?)?;
                format!("(({b}) << (({a}) & 31u))")
            }
            "v_lshrrev_b32" => {
                let a = self.read_u32_op(inst, v.src.first()?)?;
                let b = self.read_u32_op(inst, v.src.get(1)?)?;
                format!("(({b}) >> (({a}) & 31u))")
            }
            "v_ashrrev_i32" => {
                let a = self.read_u32_op(inst, v.src.first()?)?;
                let b = self.read_u32_op(inst, v.src.get(1)?)?;
                format!("uint(int({b}) >> (({a}) & 31u))")
            }
            "v_min_u32" => {
                let a = self.read_u32_op(inst, v.src.first()?)?;
                let b = self.read_u32_op(inst, v.src.get(1)?)?;
                format!("min({a}, {b})")
            }
            "v_max_u32" => {
                let a = self.read_u32_op(inst, v.src.first()?)?;
                let b = self.read_u32_op(inst, v.src.get(1)?)?;
                format!("max({a}, {b})")
            }
            "v_min_i32" => {
                let a = self.read_u32_op(inst, v.src.first()?)?;
                let b = self.read_u32_op(inst, v.src.get(1)?)?;
                format!("uint(min(int({a}), int({b})))")
            }
            "v_max_i32" => {
                let a = self.read_u32_op(inst, v.src.first()?)?;
                let b = self.read_u32_op(inst, v.src.get(1)?)?;
                format!("uint(max(int({a}), int({b})))")
            }
            "v_cndmask_b32" => {
                let a = self.read_u32_op(inst, v.src.first()?)?;
                let b = self.read_u32_op(inst, v.src.get(1)?)?;
                let cond = match v.src.get(2) {
                    Some(Operand::Scalar { code, .. }) => {
                        let cv = inst.read(Reg::S(*code))?;
                        self.read_bool_val(cv)?
                    }
                    _ => {
                        let cv = inst.read(Reg::S(VCC))?;
                        self.read_bool_val(cv)?
                    }
                };
                format!("({cond} ? ({b}) : ({a}))")
            }
            // Native FP32 + FP16 vector arithmetic
            "v_add_f32" => {
                let a = self.read_f32_op(inst, v.src.first()?, v, 0)?;
                let b = self.read_f32_op(inst, v.src.get(1)?, v, 1)?;
                self.apply_f32_out(format!("({a} + {b})"), v)
            }
            "v_sub_f32" => {
                let a = self.read_f32_op(inst, v.src.first()?, v, 0)?;
                let b = self.read_f32_op(inst, v.src.get(1)?, v, 1)?;
                self.apply_f32_out(format!("({a} - {b})"), v)
            }
            "v_subrev_f32" => {
                let a = self.read_f32_op(inst, v.src.first()?, v, 0)?;
                let b = self.read_f32_op(inst, v.src.get(1)?, v, 1)?;
                self.apply_f32_out(format!("({b} - {a})"), v)
            }
            "v_mul_f32" | "v_mul_legacy_f32" => {
                let a = self.read_f32_op(inst, v.src.first()?, v, 0)?;
                let b = self.read_f32_op(inst, v.src.get(1)?, v, 1)?;
                let prod = if name == "v_mul_legacy_f32" {
                    format!("(({a} == 0.0f || {b} == 0.0f) ? 0.0f : ({a} * {b}))")
                } else {
                    format!("({a} * {b})")
                };
                self.apply_f32_out(prod, v)
            }
            "v_fma_f32" | "v_mad_f32" => {
                let a = self.read_f32_op(inst, v.src.first()?, v, 0)?;
                let b = self.read_f32_op(inst, v.src.get(1)?, v, 1)?;
                let c = self.read_f32_op(inst, v.src.get(2)?, v, 2)?;
                self.apply_f32_out(format!("fma({a}, {b}, {c})"), v)
            }
            "v_fmac_f32" => {
                let a = self.read_f32_op(inst, v.src.first()?, v, 0)?;
                let b = self.read_f32_op(inst, v.src.get(1)?, v, 1)?;
                let acc = inst.read(Reg::V(dst_reg))?;
                let c = format!("as_type<float>(v{})", acc.0);
                self.apply_f32_out(format!("fma({a}, {b}, {c})"), v)
            }
            "v_min_f32" => {
                let a = self.read_f32_op(inst, v.src.first()?, v, 0)?;
                let b = self.read_f32_op(inst, v.src.get(1)?, v, 1)?;
                self.apply_f32_out(format!("fmin({a}, {b})"), v)
            }
            "v_max_f32" => {
                let a = self.read_f32_op(inst, v.src.first()?, v, 0)?;
                let b = self.read_f32_op(inst, v.src.get(1)?, v, 1)?;
                self.apply_f32_out(format!("fmax({a}, {b})"), v)
            }
            "v_rcp_f32" => {
                let a = self.read_f32_op(inst, v.src.first()?, v, 0)?;
                self.apply_f32_out(format!("(1.0f / ({a}))"), v)
            }
            "v_rsq_f32" => {
                let a = self.read_f32_op(inst, v.src.first()?, v, 0)?;
                self.apply_f32_out(format!("rsqrt({a})"), v)
            }
            "v_sqrt_f32" => {
                let a = self.read_f32_op(inst, v.src.first()?, v, 0)?;
                self.apply_f32_out(format!("sqrt({a})"), v)
            }
            "v_floor_f32" => {
                let a = self.read_f32_op(inst, v.src.first()?, v, 0)?;
                self.apply_f32_out(format!("floor({a})"), v)
            }
            "v_ceil_f32" => {
                let a = self.read_f32_op(inst, v.src.first()?, v, 0)?;
                self.apply_f32_out(format!("ceil({a})"), v)
            }
            "v_trunc_f32" => {
                let a = self.read_f32_op(inst, v.src.first()?, v, 0)?;
                self.apply_f32_out(format!("trunc({a})"), v)
            }
            "v_fract_f32" => {
                let a = self.read_f32_op(inst, v.src.first()?, v, 0)?;
                self.apply_f32_out(format!("fract({a})"), v)
            }
            "v_cvt_f32_u32" => {
                let a = self.read_u32_op(inst, v.src.first()?)?;
                self.apply_f32_out(format!("float({a})"), v)
            }
            "v_cvt_f32_i32" => {
                let a = self.read_u32_op(inst, v.src.first()?)?;
                self.apply_f32_out(format!("float(int({a}))"), v)
            }
            "v_cvt_u32_f32" => {
                let a = self.read_f32_op(inst, v.src.first()?, v, 0)?;
                format!("uint(clamp({a}, 0.0f, 4294967040.0f))")
            }
            "v_cvt_i32_f32" => {
                let a = self.read_f32_op(inst, v.src.first()?, v, 0)?;
                format!("uint(int(clamp({a}, -2147483648.0f, 2147483520.0f)))")
            }
            "v_cvt_f16_f32" => {
                let a = self.read_f32_op(inst, v.src.first()?, v, 0)?;
                format!("uint(as_type<ushort>(half({a})))")
            }
            "v_cvt_f32_f16" => {
                let a = self.read_u32_op(inst, v.src.first()?)?;
                self.apply_f32_out(format!("float(as_type<half>(ushort(({a}) & 0xffffu)))"), v)
            }
            "v_cvt_pkrtz_f16_f32" => {
                let a = self.read_f32_op(inst, v.src.first()?, v, 0)?;
                let b = self.read_f32_op(inst, v.src.get(1)?, v, 1)?;
                format!("as_type<uint>(half2(half({a}), half({b})))")
            }
            "v_med3_f32" => {
                let a = self.read_f32_op(inst, v.src.first()?, v, 0)?;
                let b = self.read_f32_op(inst, v.src.get(1)?, v, 1)?;
                let c = self.read_f32_op(inst, v.src.get(2)?, v, 2)?;
                self.apply_f32_out(format!("fmax(fmin({a}, {b}), fmin(fmax({a}, {b}), {c}))"), v)
            }
            "v_exp_f32" => {
                let a = self.read_f32_op(inst, v.src.first()?, v, 0)?;
                self.apply_f32_out(format!("exp2({a})"), v)
            }
            "v_log_f32" => {
                let a = self.read_f32_op(inst, v.src.first()?, v, 0)?;
                self.apply_f32_out(format!("log2({a})"), v)
            }
            "v_sin_f32" => {
                let a = self.read_f32_op(inst, v.src.first()?, v, 0)?;
                self.apply_f32_out(format!("sin(({a}) * 6.28318530718f)"), v)
            }
            "v_cos_f32" => {
                let a = self.read_f32_op(inst, v.src.first()?, v, 0)?;
                self.apply_f32_out(format!("cos(({a}) * 6.28318530718f)"), v)
            }
            "v_mbcnt_lo_u32_b32" => {
                let a = self.read_u32_op(inst, v.src.first()?)?;
                let b = self.read_u32_op(inst, v.src.get(1)?)?;
                format!("(popcount(({a}) & ((1u << _lane) - 1u)) + ({b}))")
            }
            "v_bfe_u32" => {
                let a = self.read_u32_op(inst, v.src.first()?)?;
                let b = self.read_u32_op(inst, v.src.get(1)?)?;
                let c = self.read_u32_op(inst, v.src.get(2)?)?;
                format!("extract_bits({a}, ({b}) & 31u, ({c}) & 31u)")
            }
            "v_bfe_i32" => {
                let a = self.read_u32_op(inst, v.src.first()?)?;
                let b = self.read_u32_op(inst, v.src.get(1)?)?;
                let c = self.read_u32_op(inst, v.src.get(2)?)?;
                format!("uint(extract_bits(int({a}), ({b}) & 31u, ({c}) & 31u))")
            }
            "v_bfi_b32" => {
                let a = self.read_u32_op(inst, v.src.first()?)?;
                let b = self.read_u32_op(inst, v.src.get(1)?)?;
                let c = self.read_u32_op(inst, v.src.get(2)?)?;
                format!("((({a}) & ({b})) | ((~({a})) & ({c})))")
            }
            _ => return None,
        };
        self.write_vgpr(inst, dst_reg, &expr, guard, ind)
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_buffer(
        &mut self,
        site: Site,
        inst: &Inst,
        name: &str,
        data: Option<Operand>,
        addr: Operand,
        soffset: Operand,
        offset: u16,
        offen: bool,
        glc: bool,
        guard: Option<&str>,
        ind: &str,
    ) -> Option<()> {
        let entry = self.resolve_buffer_entry(site)?;
        self.heap = true;
        let tid = self.next_tmp();
        let mut byte_off = format!("{}u", offset);
        if offen {
            let voff = self.read_u32_op(inst, &addr)?;
            byte_off = format!("({byte_off} + {voff})");
        }
        if !matches!(soffset, Operand::Scalar { code: NULL, .. } | Operand::Const(128)) {
            let so = self.read_u32_op(inst, &soffset)?;
            byte_off = format!("({byte_off} + {so})");
        }
        let Operand::Vector { reg: dreg, .. } = data? else {
            return None;
        };

        let _ = writeln!(self.body, "{ind}HeapEntry _he{tid} = {entry};");
        let _ = writeln!(self.body, "{ind}ulong _off{tid} = ulong({byte_off});");

        match name {
            "buffer_load_dword" | "buffer_load_dwordx2" | "buffer_load_dwordx4" => {
                let count = match name {
                    "buffer_load_dword" => 1u8,
                    "buffer_load_dwordx2" => 2,
                    _ => 4,
                };
                for k in 0..count {
                    let k_off = u64::from(k) * 4;
                    let expr = format!(
                        "((_he{tid}.gpu != 0ul && (_off{tid} + {k_off}ul + 4ul) <= _he{tid}.metadata) \
                         ? *(const device uint *)(_he{tid}.gpu + _off{tid} + {k_off}ul) : 0u)"
                    );
                    self.write_vgpr(inst, dreg + k, &expr, guard, ind)?;
                }
            }
            "buffer_store_dword" | "buffer_store_dwordx2" | "buffer_store_dwordx4" => {
                self.heap_writes = true;
                let count = match name {
                    "buffer_store_dword" => 1u8,
                    "buffer_store_dwordx2" => 2,
                    _ => 4,
                };
                let cond = match guard {
                    Some(g) => format!("({g}) && _he{tid}.gpu != 0ul"),
                    None => format!("_he{tid}.gpu != 0ul"),
                };
                let _ = writeln!(self.body, "{ind}if ({cond}) {{");
                for k in 0..count {
                    let k_off = u64::from(k) * 4;
                    let v = inst.read(Reg::V(dreg + k))?;
                    let _ = writeln!(
                        self.body,
                        "{ind}    if ((_off{tid} + {k_off}ul + 4ul) <= _he{tid}.metadata) \
                         *(device uint *)(_he{tid}.gpu + _off{tid} + {k_off}ul) = v{};",
                        v.0
                    );
                }
                let _ = writeln!(self.body, "{ind}}}");
            }
            // Native 32-bit Metal buffer atomics
            "buffer_atomic_add" | "buffer_atomic_umax" | "buffer_atomic_umin" | "buffer_atomic_and"
            | "buffer_atomic_or" | "buffer_atomic_xor" | "buffer_atomic_swap" => {
                self.heap_writes = true;
                let fn_name = match name {
                    "buffer_atomic_add" => "atomic_fetch_add_explicit",
                    "buffer_atomic_umax" => "atomic_fetch_max_explicit",
                    "buffer_atomic_umin" => "atomic_fetch_min_explicit",
                    "buffer_atomic_and" => "atomic_fetch_and_explicit",
                    "buffer_atomic_or" => "atomic_fetch_or_explicit",
                    "buffer_atomic_xor" => "atomic_fetch_xor_explicit",
                    _ => "atomic_exchange_explicit",
                };
                let val = inst.read(Reg::V(dreg))?;
                let cond = match guard {
                    Some(g) => format!("({g}) && _he{tid}.gpu != 0ul && (_off{tid} + 4ul) <= _he{tid}.metadata"),
                    None => format!("_he{tid}.gpu != 0ul && (_off{tid} + 4ul) <= _he{tid}.metadata"),
                };
                let _ = writeln!(self.body, "{ind}uint _ar{tid} = 0u;");
                let _ = writeln!(
                    self.body,
                    "{ind}if ({cond}) _ar{tid} = {fn_name}((device atomic_uint *)(_he{tid}.gpu + _off{tid}), v{}, memory_order_relaxed);",
                    val.0
                );
                if glc {
                    self.write_vgpr(inst, dreg, &format!("_ar{tid}"), guard, ind)?;
                }
            }
            // Native Metal 3.2 64-bit buffer atomics (`atomic_ulong` supports `atomic_max_explicit`
            // and `atomic_min_explicit` natively on Apple Silicon — ZERO spin-locks!).
            "buffer_atomic_umax_x2" | "buffer_atomic_umin_x2" if !glc => {
                self.heap_writes = true;
                let fn_name = match name {
                    "buffer_atomic_umax_x2" => "atomic_max_explicit",
                    _ => "atomic_min_explicit",
                };
                let lo = inst.read(Reg::V(dreg))?;
                let hi = inst.read(Reg::V(dreg + 1))?;
                let cond = match guard {
                    Some(g) => format!("({g}) && _he{tid}.gpu != 0ul && (_off{tid} + 8ul) <= _he{tid}.metadata"),
                    None => format!("_he{tid}.gpu != 0ul && (_off{tid} + 8ul) <= _he{tid}.metadata"),
                };
                let _ = writeln!(
                    self.body,
                    "{ind}ulong _av{tid} = ulong(v{}) | (ulong(v{}) << 32ul);",
                    lo.0, hi.0
                );
                let _ = writeln!(
                    self.body,
                    "{ind}if ({cond}) {fn_name}((device atomic_ulong *)(_he{tid}.gpu + _off{tid}), _av{tid}, memory_order_relaxed);"
                );
            }
            _ => return None,
        }
        Some(())
    }

    fn emit_s_buffer_load(
        &mut self,
        site: Site,
        inst: &Inst,
        name: &str,
        data: Option<Operand>,
        offset: i32,
        soffset: Operand,
        ind: &str,
    ) -> Option<()> {
        let entry = self.resolve_buffer_entry(site)?;
        let Operand::Scalar { code: dcode, .. } = data? else {
            return None;
        };
        self.heap = true;
        let tid = self.next_tmp();
        let count = match name {
            "s_buffer_load_dword" => 1u8,
            "s_buffer_load_dwordx2" => 2,
            "s_buffer_load_dwordx4" => 4,
            _ => return None,
        };
        let mut byte_off = format!("{}u", offset as u32);
        if !matches!(soffset, Operand::Scalar { code: NULL, .. } | Operand::Const(128)) {
            let so = self.read_u32_op(inst, &soffset)?;
            byte_off = format!("({byte_off} + {so})");
        }
        let _ = writeln!(self.body, "{ind}HeapEntry _he{tid} = {entry};");
        let _ = writeln!(self.body, "{ind}ulong _off{tid} = ulong({byte_off});");
        for k in 0..count {
            let dst = inst.write(Reg::S(dcode + k))?;
            let k_off = u64::from(k) * 4;
            let _ = writeln!(
                self.body,
                "{ind}v{} = (_he{tid}.gpu != 0ul && (_off{tid} + {k_off}ul + 4ul) <= _he{tid}.metadata) \
                 ? *(const device uint *)(_he{tid}.gpu + _off{tid} + {k_off}ul) : 0u;",
                dst.0
            );
        }
        Some(())
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_image(
        &mut self,
        site: Site,
        inst: &Inst,
        name: &str,
        data: Operand,
        addr: &[Operand],
        dmask: u8,
        guard: Option<&str>,
        ind: &str,
    ) -> Option<()> {
        if !matches!(name, "image_load" | "image_store") {
            return None;
        }
        let entry = self.resolve_buffer_entry(site)?;
        let Operand::Vector { reg: dreg, .. } = data else {
            return None;
        };
        // 2D image coordinates: either 1 2-dword range or 2 NSA operands.
        let (cx, cy) = match addr {
            [Operand::Vector { reg, dwords }] if *dwords >= 2 => {
                let vx = inst.read(Reg::V(*reg))?;
                let vy = inst.read(Reg::V(*reg + 1))?;
                (format!("v{}", vx.0), format!("v{}", vy.0))
            }
            [a0, a1, ..] => (self.read_u32_op(inst, a0)?, self.read_u32_op(inst, a1)?),
            _ => return None,
        };
        self.heap = true;
        let tid = self.next_tmp();
        let slot_expr = entry.strip_prefix("res_heap[")?.strip_suffix(']')?;
        match name {
            "image_load" => {
                let _ = writeln!(
                    self.body,
                    "{ind}float4 _tx{tid} = ((const device Tex2dReadEntry *)res_heap)[{slot_expr}].tex.read(uint2({cx}, {cy}));"
                );
                let mut ch_idx = 0u8;
                let comps = ["x", "y", "z", "w"];
                for (bit, comp) in comps.iter().enumerate() {
                    if (dmask & (1u8 << bit)) != 0 {
                        self.write_vgpr(
                            inst,
                            dreg + ch_idx,
                            &format!("as_type<uint>(_tx{tid}.{comp})"),
                            guard,
                            ind,
                        )?;
                        ch_idx += 1;
                    }
                }
            }
            "image_store" => {
                self.heap_writes = true;
                let mut vals = ["0.0f".to_string(), "0.0f".to_string(), "0.0f".to_string(), "0.0f".to_string()];
                let mut ch_idx = 0u8;
                for (bit, slot) in vals.iter_mut().enumerate() {
                    if (dmask & (1u8 << bit)) != 0 {
                        let v = inst.read(Reg::V(dreg + ch_idx))?;
                        *slot = format!("as_type<float>(v{})", v.0);
                        ch_idx += 1;
                    }
                }
                let wr = format!(
                    "((const device Tex2dWriteEntry *)res_heap)[{slot_expr}].tex.write(float4({}, {}, {}, {}), uint2({cx}, {cy}));",
                    vals[0], vals[1], vals[2], vals[3]
                );
                if let Some(g) = guard {
                    let _ = writeln!(self.body, "{ind}if ({g}) {wr}");
                } else {
                    let _ = writeln!(self.body, "{ind}{wr}");
                }
            }
            _ => return None,
        }
        Some(())
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_ds(
        &mut self,
        inst: &Inst,
        name: &str,
        dst: Option<Operand>,
        addr: Option<Operand>,
        data: &[Operand],
        offset0: u8,
        offset1: u8,
        guard: Option<&str>,
        ind: &str,
    ) -> Option<()> {
        let a = self.read_u32_op(inst, &addr?)?;
        let byte_off = u32::from(offset0) | (u32::from(offset1) << 8);
        self.uses_lds = true;
        match name {
            "ds_read_b32" => {
                let Operand::Vector { reg: dreg, .. } = dst? else {
                    return None;
                };
                let expr = format!("_lds[((({a}) + {byte_off}u) >> 2u) & 4095u]");
                self.write_vgpr(inst, dreg, &expr, guard, ind)?;
            }
            "ds_write_b32" => {
                let val = self.read_u32_op(inst, data.first()?)?;
                if let Some(g) = guard {
                    let _ = writeln!(
                        self.body,
                        "{ind}if ({g}) _lds[((({a}) + {byte_off}u) >> 2u) & 4095u] = {val};"
                    );
                } else {
                    let _ = writeln!(self.body, "{ind}_lds[((({a}) + {byte_off}u) >> 2u) & 4095u] = {val};");
                }
            }
            _ => return None,
        }
        Some(())
    }

    fn finish(self) -> String {
        let mut out = String::with_capacity(self.body.len() + 1024);
        out.push_str("#include <metal_stdlib>\nusing namespace metal;\n");
        out.push_str("struct HeapEntry { ulong gpu; ulong view; ulong metadata; };\n");
        out.push_str("struct Tex2dReadEntry { ulong gpu; texture2d<float, access::read> tex; ulong metadata; };\n");
        out.push_str("struct Tex2dWriteEntry { ulong gpu; texture2d<float, access::write> tex; ulong metadata; };\n");
        let _ = writeln!(
            out,
            "// Direct RDNA 2 -> MSL compute shader (tg={}x{}x{})",
            self.threads[0], self.threads[1], self.threads[2]
        );
        out.push_str(
            "kernel void cs_main(\n\
             \x20   const device HeapEntry *res_heap [[buffer(0)]],\n\
             \x20   const device HeapEntry *smp_heap [[buffer(1)]],\n\
             \x20   const constant uint *tlab [[buffer(2)]],\n\
             \x20   uint3 _tid [[thread_position_in_threadgroup]],\n\
             \x20   uint3 _gid [[threadgroup_position_in_grid]],\n\
             \x20   uint _lane [[thread_index_in_simdgroup]])\n{\n\
             \x20   (void)res_heap; (void)smp_heap; (void)tlab; (void)_tid; (void)_gid; (void)_lane;\n",
        );
        if self.uses_lds {
            out.push_str("    threadgroup uint _lds[4096];\n");
        }
        let mut uvals: Vec<u32> = self.uint_vals.into_iter().map(|v| v.0).collect();
        uvals.sort_unstable();
        for chunk in uvals.chunks(8) {
            out.push_str("    uint ");
            for (i, id) in chunk.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                let _ = write!(out, "v{id} = 0u");
            }
            out.push_str(";\n");
        }
        let mut bvals: Vec<u32> = self.bool_vals.into_iter().map(|v| v.0).collect();
        bvals.sort_unstable();
        for chunk in bvals.chunks(8) {
            out.push_str("    bool ");
            for (i, id) in chunk.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                let _ = write!(out, "b{id} = false");
            }
            out.push_str(";\n");
        }
        out.push_str(&self.body);
        out.push_str("}\n");
        out
    }
}

fn inline_const_u32(c: u8) -> Option<u32> {
    match c {
        128..=192 => Some(u32::from(c - 128)),
        193..=208 => Some((-(i32::from(c - 192))) as u32),
        240 => Some(0.5f32.to_bits()),
        241 => Some((-0.5f32).to_bits()),
        242 => Some(1.0f32.to_bits()),
        243 => Some((-1.0f32).to_bits()),
        244 => Some(2.0f32.to_bits()),
        245 => Some((-2.0f32).to_bits()),
        246 => Some(4.0f32.to_bits()),
        247 => Some((-4.0f32).to_bits()),
        248 => Some((1.0f32 / (2.0 * std::f32::consts::PI)).to_bits()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::{ComputeIo, ResourceType, RootParam, UsedResource};

    #[test]
    fn direct_msl_emits_alu_buffer_and_native_64bit_atomic() {
        let s_mov_b32 = |sdst: u8, src0: u32| 0xBE80_0000 | (sdst as u32) << 16 | 0x03 << 8 | src0;
        let vop1 = |op: u32, vdst: u8, src0: u32| 0x7E00_0000 | (vdst as u32) << 17 | op << 9 | src0;
        // MUBUF: buffer_load_dword / buffer_store_dword / buffer_atomic_umax_x2 (offen=1)
        let mubuf = |op: u32, vaddr: u8, vdata: u8, srsrc: u8, glc: bool| -> [u32; 2] {
            [
                0xE000_0000 | (op << 18) | (u32::from(glc) << 14) | (1 << 12),
                u32::from(vaddr) | (u32::from(vdata) << 8) | ((u32::from(srsrc) >> 2) << 16) | (128 << 24),
            ]
        };
        let v0 = 256u32;
        let words = vec![
            s_mov_b32(5, 0x80),
            // s_load_dwordx4 s[8:11], s[4:5], 0
            0x3D << 26 | 0x02 << 18 | 8 << 6 | (4 >> 1),
            125 << 25,
            // v1 = v0 << 2 (byte offset)
            0x1A << 25 | 1 << 17 | (v0 & 0xFF) << 9 | 130,
            // buffer_load_dword v2, v1, s[8:11], 0 offen
            mubuf(0x0c, 1, 2, 8, false)[0],
            mubuf(0x0c, 1, 2, 8, false)[1],
            // v2 = v2 + 1.0f (v_add_f32 v2, 1.0, v2)
            0x03 << 25 | 2 << 17 | 2 << 9 | 242,
            // buffer_store_dword v2, v1, s[8:11], 0 offen
            mubuf(0x1c, 1, 2, 8, false)[0],
            mubuf(0x1c, 1, 2, 8, false)[1],
            // v3 = 0 (offset 0), v4 = v0, v5 = 1
            vop1(0x001, 3, 128),
            vop1(0x001, 4, v0),
            vop1(0x001, 5, 129),
            // buffer_atomic_umax_x2 v[4:5], v3, s[8:11], 0 offen (op 0x58)
            mubuf(0x58, 3, 4, 8, false)[0],
            mubuf(0x58, 3, 4, 8, false)[1],
            0xBF81_0000, // s_endpgm
        ];
        let native = NativeProgram {
            stage: HwStage::Cs,
            wave64: false,
            vgprs: 16,
            layout: vec![
                RootParam { root: RootType::Constants, table_offset_dwords: 0, sgprs: 1, base_register: 0, user_data: 0, slot: 0 },
                RootParam { root: RootType::Table, table_offset_dwords: 0, sgprs: 1, base_register: 0, user_data: 4, slot: 1 },
            ],
            used: vec![UsedResource {
                kind: ResourceType::Uav,
                root: RootType::Table,
                table_offset_dwords: 0,
                lower_bound: 0,
                stride: 0,
                dwords: 4,
                user_data: 4,
                slot: 1,
            }],
            io: StageIo::Cs(ComputeIo { rsrc2: 7 << 1, threads: [32, 1, 1] }),
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };
        let p = crate::ir::build(&native.code, native.wave64, native.vgprs).unwrap();
        let st = crate::structure::structure(&p).unwrap();
        let res = crate::resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
        let io = crate::io::raise(&p, &native).unwrap();
        let msl = try_emit_compute(&native, &p, &st, &io, &res).expect("direct MSL emitted");
        assert!(msl.source.contains("kernel void cs_main"), "{}", msl.source);
        assert!(msl.source.contains("atomic_max_explicit"), "{}", msl.source);
        assert!(msl.source.contains("device atomic_ulong *"), "{}", msl.source);
        assert_eq!(msl.threads, [32, 1, 1]);
    }
}
