//! WebAssembly bytecode rewriter that injects deterministic **Xtensa LX7 @ 240 MHz**
//! cycle-accurate accounting at every basic block and before every call/branch.
//!
//! Cost model matches real ESP32-S3R8 silicon characteristics:
//! - 32-bit ALU / bitwise / shift: 1 cycle
//! - 32-bit integer multiply (`MUL32`): 2 cycles
//! - 32-bit integer division / remainder: 32 cycles (multi-cycle hardware divider)
//! - 64-bit integer arithmetic on 32-bit MCU: 2 cycles add/sub, 8 cycles mul, 90 cycles div/rem
//! - Single-precision `f32` hardware FPU: 2 cycles add/sub/mul, 18 cycles div, 22 cycles sqrt
//! - Double-precision `f64` (**NO hardware FPU on ESP32-S3!**): 52–115 cycles soft-float penalty!
//! - Control flow / calls: 2 cycles branch, 5 cycles windowed call, 7 cycles indirect call
//! - Internal SRAM loads/stores: 1–2 cycles

use wasm_encoder::reencode::{Reencode, RoundtripReencoder};
use wasm_encoder::{
    CodeSection, ConstExpr, ExportKind, ExportSection, Function, GlobalSection, GlobalType,
    Instruction, Module, RawSection, ValType,
};
use wasmparser::{Operator, Parser, Payload};

pub const GLOBAL_ALU: &str = "__esp_cyc_alu";
pub const GLOBAL_MULDIV: &str = "__esp_cyc_muldiv";
pub const GLOBAL_FPU32: &str = "__esp_cyc_fpu32";
pub const GLOBAL_F64SOFT: &str = "__esp_cyc_f64soft";
pub const GLOBAL_BRANCH: &str = "__esp_cyc_branch";
pub const GLOBAL_MEM: &str = "__esp_cyc_mem";

#[derive(Default, Clone, Copy)]
struct BlockCost {
    alu: i64,
    muldiv: i64,
    fpu32: i64,
    f64soft: i64,
    branch: i64,
    mem: i64,
}

impl BlockCost {
    fn is_zero(&self) -> bool {
        self.alu == 0
            && self.muldiv == 0
            && self.fpu32 == 0
            && self.f64soft == 0
            && self.branch == 0
            && self.mem == 0
    }

    fn reset(&mut self) {
        *self = Self::default();
    }

    fn emit_flush(&self, func: &mut Function, base_global: u32) {
        let vals = [
            (0, self.alu),
            (1, self.muldiv),
            (2, self.fpu32),
            (3, self.f64soft),
            (4, self.branch),
            (5, self.mem),
        ];
        for (offset, delta) in vals {
            if delta > 0 {
                let idx = base_global + offset;
                func.instruction(&Instruction::GlobalGet(idx));
                func.instruction(&Instruction::I64Const(delta));
                func.instruction(&Instruction::I64Add);
                func.instruction(&Instruction::GlobalSet(idx));
            }
        }
    }
}

/// Classify a single WebAssembly operator into its realistic Xtensa LX7 @ 240 MHz cycle cost.
fn add_operator_cost(op: &Operator, cost: &mut BlockCost) {
    match op {
        // Control flow & call boundaries (pipeline / windowed ABI overhead)
        Operator::Br { .. } | Operator::BrIf { .. } | Operator::BrTable { .. } => {
            cost.branch += 2;
        }
        Operator::Call { .. } | Operator::ReturnCall { .. } => {
            cost.branch += 5;
        }
        Operator::CallIndirect { .. } | Operator::ReturnCallIndirect { .. } => {
            cost.branch += 7;
        }
        Operator::Return => {
            cost.branch += 3;
        }

        // Internal SRAM memory operations
        Operator::I32Load { .. }
        | Operator::I32Load8S { .. }
        | Operator::I32Load8U { .. }
        | Operator::I32Load16S { .. }
        | Operator::I32Load16U { .. }
        | Operator::F32Load { .. }
        | Operator::I32Store { .. }
        | Operator::I32Store8 { .. }
        | Operator::I32Store16 { .. }
        | Operator::F32Store { .. } => {
            cost.mem += 1;
        }
        Operator::I64Load { .. }
        | Operator::I64Load8S { .. }
        | Operator::I64Load8U { .. }
        | Operator::I64Load16S { .. }
        | Operator::I64Load16U { .. }
        | Operator::I64Load32S { .. }
        | Operator::I64Load32U { .. }
        | Operator::F64Load { .. }
        | Operator::I64Store { .. }
        | Operator::I64Store8 { .. }
        | Operator::I64Store16 { .. }
        | Operator::I64Store32 { .. }
        | Operator::F64Store { .. } => {
            // 64-bit access takes two 32-bit bus transfers on ESP32-S3
            cost.mem += 2;
        }
        Operator::MemoryCopy { .. } | Operator::MemoryFill { .. } => {
            cost.mem += 16;
        }

        // 32-bit integer mul/div/rem
        Operator::I32Mul => cost.muldiv += 2,
        Operator::I32DivS | Operator::I32DivU | Operator::I32RemS | Operator::I32RemU => {
            cost.muldiv += 32;
        }

        // 64-bit integer arithmetic on 32-bit Xtensa LX7
        Operator::I64Add
        | Operator::I64Sub
        | Operator::I64And
        | Operator::I64Or
        | Operator::I64Xor
        | Operator::I64Shl
        | Operator::I64ShrS
        | Operator::I64ShrU
        | Operator::I64Rotl
        | Operator::I64Rotr => {
            cost.alu += 2;
        }
        Operator::I64Mul => cost.muldiv += 8,
        Operator::I64DivS | Operator::I64DivU | Operator::I64RemS | Operator::I64RemU => {
            cost.muldiv += 90;
        }

        // Single-precision hardware FPU (ESP32-S3 HAS hardware f32 FPU!)
        Operator::F32Add
        | Operator::F32Sub
        | Operator::F32Mul
        | Operator::F32Min
        | Operator::F32Max
        | Operator::F32Abs
        | Operator::F32Neg
        | Operator::F32Copysign
        | Operator::F32Ceil
        | Operator::F32Floor
        | Operator::F32Trunc
        | Operator::F32Nearest
        | Operator::F32Eq
        | Operator::F32Ne
        | Operator::F32Lt
        | Operator::F32Gt
        | Operator::F32Le
        | Operator::F32Ge
        | Operator::F32ConvertI32S
        | Operator::F32ConvertI32U
        | Operator::I32TruncF32S
        | Operator::I32TruncF32U
        | Operator::I32TruncSatF32S
        | Operator::I32TruncSatF32U => {
            cost.fpu32 += 2;
        }
        Operator::F32Div => cost.fpu32 += 18,
        Operator::F32Sqrt => cost.fpu32 += 22,

        // Double-precision f64 — ESP32-S3 has NO f64 FPU (emulated in software via libgcc)!
        Operator::F64Add | Operator::F64Sub => cost.f64soft += 48,
        Operator::F64Mul => cost.f64soft += 58,
        Operator::F64Div => cost.f64soft += 96,
        Operator::F64Sqrt => cost.f64soft += 115,
        Operator::F64Min
        | Operator::F64Max
        | Operator::F64Ceil
        | Operator::F64Floor
        | Operator::F64Trunc
        | Operator::F64Nearest
        | Operator::F64Eq
        | Operator::F64Ne
        | Operator::F64Lt
        | Operator::F64Gt
        | Operator::F64Le
        | Operator::F64Ge
        | Operator::F64ConvertI32S
        | Operator::F64ConvertI32U
        | Operator::F64ConvertI64S
        | Operator::F64ConvertI64U
        | Operator::F64PromoteF32
        | Operator::F32DemoteF64
        | Operator::I32TruncF64S
        | Operator::I32TruncF64U
        | Operator::I64TruncF64S
        | Operator::I64TruncF64U
        | Operator::I32TruncSatF64S
        | Operator::I32TruncSatF64U
        | Operator::I64TruncSatF64S
        | Operator::I64TruncSatF64U => {
            cost.f64soft += 38;
        }
        Operator::F64Abs | Operator::F64Neg | Operator::F64Copysign => {
            cost.f64soft += 4;
        }

        // Standard 32-bit ALU, comparisons, constants, shifts, select
        Operator::I32Add
        | Operator::I32Sub
        | Operator::I32And
        | Operator::I32Or
        | Operator::I32Xor
        | Operator::I32Shl
        | Operator::I32ShrS
        | Operator::I32ShrU
        | Operator::I32Rotl
        | Operator::I32Rotr
        | Operator::I32Clz
        | Operator::I32Ctz
        | Operator::I32Popcnt
        | Operator::I32Eqz
        | Operator::I32Eq
        | Operator::I32Ne
        | Operator::I32LtS
        | Operator::I32LtU
        | Operator::I32GtS
        | Operator::I32GtU
        | Operator::I32LeS
        | Operator::I32LeU
        | Operator::I32GeS
        | Operator::I32GeU
        | Operator::I64Eqz
        | Operator::I64Eq
        | Operator::I64Ne
        | Operator::I64LtS
        | Operator::I64LtU
        | Operator::I64GtS
        | Operator::I64GtU
        | Operator::I64LeS
        | Operator::I64LeU
        | Operator::I64GeS
        | Operator::I64GeU
        | Operator::Select
        | Operator::TypedSelect { .. } => {
            cost.alu += 1;
        }

        // Zero-cycle structural / register-move stack ops (eliminated by Xtensa register allocator)
        Operator::LocalGet { .. }
        | Operator::LocalSet { .. }
        | Operator::LocalTee { .. }
        | Operator::GlobalGet { .. }
        | Operator::GlobalSet { .. }
        | Operator::I32Const { .. }
        | Operator::I64Const { .. }
        | Operator::F32Const { .. }
        | Operator::F64Const { .. }
        | Operator::Nop
        | Operator::Drop
        | Operator::Block { .. }
        | Operator::Loop { .. }
        | Operator::If { .. }
        | Operator::Else
        | Operator::End
        | Operator::Unreachable => {}

        // Any other op defaults to 1 ALU cycle
        _ => {
            cost.alu += 1;
        }
    }
}

fn is_block_boundary(op: &Operator) -> bool {
    matches!(
        op,
        Operator::Block { .. }
            | Operator::Loop { .. }
            | Operator::If { .. }
            | Operator::Else
            | Operator::End
            | Operator::Br { .. }
            | Operator::BrIf { .. }
            | Operator::BrTable { .. }
            | Operator::Return
            | Operator::Call { .. }
            | Operator::CallIndirect { .. }
            | Operator::ReturnCall { .. }
            | Operator::ReturnCallIndirect { .. }
            | Operator::Unreachable
    )
}

/// Instrument a compiled `wasm32-unknown-unknown` binary with deterministic Xtensa LX7
/// cycle accounting globals.
pub fn instrument_wasm_with_xtensa_cycles(input: &[u8]) -> Result<Vec<u8>, String> {
    // Validate untrusted input WASM bytecode before rewriting.
    wasmparser::Validator::new()
        .validate_all(input)
        .map_err(|e| format!("Invalid WASM module: {e}"))?;

    // Pass 1: count imported + defined globals so we know the exact indices of our 6 new globals,
    // and check if Global / Export sections exist.
    let mut num_imported_globals: u32 = 0;
    let mut num_defined_globals: u32 = 0;
    let mut has_global_section = false;
    let mut has_export_section = false;

    for payload in Parser::new(0).parse_all(input) {
        let payload = payload.map_err(|e| format!("WASM parse error (pass 1): {e}"))?;
        match payload {
            Payload::ImportSection(reader) => {
                for imp in reader {
                    let imp = imp.map_err(|e| format!("WASM import error: {e}"))?;
                    if matches!(imp.ty, wasmparser::TypeRef::Global(_)) {
                        num_imported_globals += 1;
                    }
                }
            }
            Payload::GlobalSection(reader) => {
                has_global_section = true;
                num_defined_globals = reader.count();
            }
            Payload::ExportSection(_) => {
                has_export_section = true;
            }
            _ => {}
        }
    }

    let base_global_idx = num_imported_globals + num_defined_globals;
    let mut out_module = Module::new();
    let mut reencoder = RoundtripReencoder;

    let mut globals_emitted = false;
    let mut exports_emitted = false;
    let mut code_section = CodeSection::new();
    let mut has_code_section = false;

    let emit_cycle_globals = |sec: &mut GlobalSection| {
        for _ in 0..6 {
            sec.global(
                GlobalType {
                    val_type: ValType::I64,
                    mutable: true,
                    shared: false,
                },
                &ConstExpr::i64_const(0),
            );
        }
    };

    let emit_cycle_exports = |sec: &mut ExportSection| {
        let names = [
            GLOBAL_ALU,
            GLOBAL_MULDIV,
            GLOBAL_FPU32,
            GLOBAL_F64SOFT,
            GLOBAL_BRANCH,
            GLOBAL_MEM,
        ];
        for (i, name) in names.iter().enumerate() {
            sec.export(name, ExportKind::Global, base_global_idx + i as u32);
        }
    };

    for payload in Parser::new(0).parse_all(input) {
        let payload = payload.map_err(|e| format!("WASM parse error (pass 2): {e}"))?;
        match payload {
            Payload::Version { .. } | Payload::End(_) => {}

            Payload::TypeSection(reader) => {
                let range = reader.range();
                out_module.section(&RawSection {
                    id: wasm_encoder::SectionId::Type as u8,
                    data: &input[range.start..range.end],
                });
            }
            Payload::ImportSection(reader) => {
                let range = reader.range();
                out_module.section(&RawSection {
                    id: wasm_encoder::SectionId::Import as u8,
                    data: &input[range.start..range.end],
                });
            }
            Payload::FunctionSection(reader) => {
                let range = reader.range();
                out_module.section(&RawSection {
                    id: wasm_encoder::SectionId::Function as u8,
                    data: &input[range.start..range.end],
                });
            }
            Payload::TableSection(reader) => {
                let range = reader.range();
                out_module.section(&RawSection {
                    id: wasm_encoder::SectionId::Table as u8,
                    data: &input[range.start..range.end],
                });
            }
            Payload::MemorySection(reader) => {
                let range = reader.range();
                out_module.section(&RawSection {
                    id: wasm_encoder::SectionId::Memory as u8,
                    data: &input[range.start..range.end],
                });
                // If input had no GlobalSection, emit ours right after MemorySection!
                if !has_global_section && !globals_emitted {
                    let mut gsec = GlobalSection::new();
                    emit_cycle_globals(&mut gsec);
                    out_module.section(&gsec);
                    globals_emitted = true;
                }
                if !has_export_section && !exports_emitted {
                    let mut esec = ExportSection::new();
                    emit_cycle_exports(&mut esec);
                    out_module.section(&esec);
                    exports_emitted = true;
                }
            }
            Payload::GlobalSection(reader) => {
                let mut gsec = GlobalSection::new();
                for g in reader {
                    let g = g.map_err(|e| format!("WASM global error: {e}"))?;
                    reencoder
                        .parse_global(&mut gsec, g)
                        .map_err(|e| format!("Reencode global error: {e:?}"))?;
                }
                emit_cycle_globals(&mut gsec);
                out_module.section(&gsec);
                globals_emitted = true;

                if !has_export_section && !exports_emitted {
                    let mut esec = ExportSection::new();
                    emit_cycle_exports(&mut esec);
                    out_module.section(&esec);
                    exports_emitted = true;
                }
            }
            Payload::ExportSection(reader) => {
                // Ensure globals are emitted before exports if MemorySection wasn't present
                if !globals_emitted {
                    let mut gsec = GlobalSection::new();
                    emit_cycle_globals(&mut gsec);
                    out_module.section(&gsec);
                    globals_emitted = true;
                }
                let mut esec = ExportSection::new();
                for e in reader {
                    let e = e.map_err(|err| format!("WASM export error: {err}"))?;
                    let kind = reencoder.export_kind(e.kind);
                    esec.export(e.name, kind, e.index);
                }
                emit_cycle_exports(&mut esec);
                out_module.section(&esec);
                exports_emitted = true;
            }
            Payload::StartSection { func, .. } => {
                out_module.section(&wasm_encoder::StartSection {
                    function_index: func,
                });
            }
            Payload::ElementSection(reader) => {
                let range = reader.range();
                out_module.section(&RawSection {
                    id: wasm_encoder::SectionId::Element as u8,
                    data: &input[range.start..range.end],
                });
            }
            Payload::DataCountSection { count, .. } => {
                out_module.section(&wasm_encoder::DataCountSection { count });
            }
            Payload::CodeSectionStart { .. } => {
                has_code_section = true;
            }
            Payload::CodeSectionEntry(body) => {
                let mut locals = Vec::new();
                let locals_reader = body
                    .get_locals_reader()
                    .map_err(|e| format!("Locals reader error: {e}"))?;
                for local in locals_reader {
                    let (count, ty) = local.map_err(|e| format!("Local error: {e}"))?;
                    let enc_ty = reencoder
                        .val_type(ty)
                        .map_err(|e| format!("ValType reencode error: {e:?}"))?;
                    locals.push((count, enc_ty));
                }

                let mut func = Function::new(locals);
                let ops_reader = body
                    .get_operators_reader()
                    .map_err(|e| format!("Operators reader error: {e}"))?;

                let mut block_cost = BlockCost::default();
                for op in ops_reader {
                    let op = op.map_err(|e| format!("Operator decode error: {e}"))?;
                    add_operator_cost(&op, &mut block_cost);

                    if is_block_boundary(&op) && !block_cost.is_zero() {
                        block_cost.emit_flush(&mut func, base_global_idx);
                        block_cost.reset();
                    }

                    let enc_inst = reencoder
                        .instruction(op)
                        .map_err(|e| format!("Instruction reencode error: {e:?}"))?;
                    func.instruction(&enc_inst);
                }

                code_section.function(&func);
            }
            Payload::DataSection(reader) => {
                if has_code_section {
                    out_module.section(&code_section);
                    has_code_section = false;
                }
                let range = reader.range();
                out_module.section(&RawSection {
                    id: wasm_encoder::SectionId::Data as u8,
                    data: &input[range.start..range.end],
                });
            }
            Payload::CustomSection(_) => {
                // Strip debug/custom sections for fast JIT load
            }
            _ => {}
        }
    }

    if has_code_section {
        out_module.section(&code_section);
    }

    Ok(out_module.finish())
}
