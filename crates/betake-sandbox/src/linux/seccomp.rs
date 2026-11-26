const ARCHITECTURE_FIELD: u32 = 4;
const NUMBER_FIELD: u32 = 0;
const FIRST_ARGUMENT_FIELD: u32 = 16;

const LOAD_WORD: u16 = 0x20;
const JUMP_IF_EQUAL: u16 = 0x15;
const JUMP_IF_AT_LEAST: u16 = 0x35;
const RETURN: u16 = 0x06;

const KILL_PROCESS: u32 = 0x8000_0000;
const ALLOW: u32 = 0x7fff_0000;
const FAIL_WITH: u32 = 0x0005_0000;

const NOT_PERMITTED: u32 = 1;
const NOT_IMPLEMENTED: u32 = 38;
const FAMILY_NOT_SUPPORTED: u32 = 97;

const UNIX: u32 = 1;
const INET: u32 = 2;
const INET6: u32 = 10;
const NETLINK: u32 = 16;

const AUDIT_AARCH64: u32 = 0xc000_00b7;
const AUDIT_X86_64: u32 = 0xc000_003e;
const FIRST_LEGACY_X32_CALL: u32 = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Architecture {
    Aarch64,
    X86_64,
}

struct Calls {
    audit: u32,
    other_table_from: Option<u32>,
    socket_makers: [u32; 2],
    not_implemented: [u32; 3],
    not_permitted: [u32; 9],
}

const AARCH64: Calls = Calls {
    audit: AUDIT_AARCH64,
    other_table_from: None,
    socket_makers: [198, 199],
    not_implemented: [425, 426, 427],
    not_permitted: [117, 270, 271, 280, 241, 217, 218, 219, 268],
};

const X86_64: Calls = Calls {
    audit: AUDIT_X86_64,
    other_table_from: Some(FIRST_LEGACY_X32_CALL),
    socket_makers: [41, 53],
    not_implemented: [425, 426, 427],
    not_permitted: [101, 310, 311, 321, 298, 248, 249, 250, 308],
};

#[derive(Clone, Copy)]
struct Instruction {
    code: u16,
    if_true: u8,
    if_false: u8,
    operand: u32,
}

const fn load(field: u32) -> Instruction {
    Instruction {
        code: LOAD_WORD,
        if_true: 0,
        if_false: 0,
        operand: field,
    }
}

const fn if_equal(operand: u32, if_true: u8, if_false: u8) -> Instruction {
    Instruction {
        code: JUMP_IF_EQUAL,
        if_true,
        if_false,
        operand,
    }
}

const fn if_at_least(operand: u32, if_true: u8, if_false: u8) -> Instruction {
    Instruction {
        code: JUMP_IF_AT_LEAST,
        if_true,
        if_false,
        operand,
    }
}

const fn answer(verdict: u32) -> Instruction {
    Instruction {
        code: RETURN,
        if_true: 0,
        if_false: 0,
        operand: verdict,
    }
}

const FAMILY_GATE: [Instruction; 7] = [
    load(FIRST_ARGUMENT_FIELD),
    if_equal(UNIX, 4, 0),
    if_equal(INET, 3, 0),
    if_equal(INET6, 2, 0),
    if_equal(NETLINK, 1, 0),
    answer(FAIL_WITH | FAMILY_NOT_SUPPORTED),
    answer(ALLOW),
];
const PAST_FAMILY_GATE: u8 = 7;

impl Architecture {
    pub fn of_this_build() -> Option<Self> {
        if cfg!(target_arch = "aarch64") {
            Some(Self::Aarch64)
        } else if cfg!(target_arch = "x86_64") {
            Some(Self::X86_64)
        } else {
            None
        }
    }

    fn calls(self) -> &'static Calls {
        match self {
            Self::Aarch64 => &AARCH64,
            Self::X86_64 => &X86_64,
        }
    }

    fn program(self) -> Vec<Instruction> {
        let calls = self.calls();
        let mut program = vec![
            load(ARCHITECTURE_FIELD),
            if_equal(calls.audit, 1, 0),
            answer(KILL_PROCESS),
            load(NUMBER_FIELD),
        ];
        if let Some(first) = calls.other_table_from {
            program.extend([if_at_least(first, 0, 1), answer(KILL_PROCESS)]);
        }
        for call in calls.socket_makers {
            program.push(if_equal(call, 0, PAST_FAMILY_GATE));
            program.extend(FAMILY_GATE);
        }
        for call in calls.not_implemented {
            program.extend([if_equal(call, 0, 1), answer(FAIL_WITH | NOT_IMPLEMENTED)]);
        }
        for call in calls.not_permitted {
            program.extend([if_equal(call, 0, 1), answer(FAIL_WITH | NOT_PERMITTED)]);
        }
        program.push(answer(ALLOW));
        program
    }
}

pub fn filter(architecture: Architecture) -> Vec<u8> {
    let mut bytes = Vec::new();
    for instruction in architecture.program() {
        bytes.extend(instruction.code.to_le_bytes());
        bytes.extend([instruction.if_true, instruction.if_false]);
        bytes.extend(instruction.operand.to_le_bytes());
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::{Architecture, filter};

    const AARCH64: u32 = 0xc000_00b7;
    const X86_64: u32 = 0xc000_003e;
    const I386: u32 = 0x4000_0003;
    const ARM: u32 = 0x4000_0028;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Verdict {
        Allow,
        Fail(u32),
        KillProcess,
    }

    struct Call {
        architecture: u32,
        number: u32,
        first_argument: u64,
    }

    impl Call {
        fn field(&self, offset: u32) -> u32 {
            let low = u32::try_from(self.first_argument & 0xffff_ffff).unwrap();
            let high = u32::try_from(self.first_argument >> 32).unwrap();
            match offset {
                0 => self.number,
                4 => self.architecture,
                16 => low,
                20 => high,
                other => panic!("the filter read offset {other}"),
            }
        }
    }

    fn judge(program: &[u8], call: &Call) -> Verdict {
        let instructions: Vec<(u16, usize, usize, u32)> = program
            .chunks(8)
            .map(|bytes| {
                assert_eq!(bytes.len(), 8);
                (
                    u16::from_le_bytes([bytes[0], bytes[1]]),
                    usize::from(bytes[2]),
                    usize::from(bytes[3]),
                    u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
                )
            })
            .collect();
        let mut accumulator = 0_u32;
        let mut counter = 0_usize;
        loop {
            let (code, if_true, if_false, operand) = instructions[counter];
            counter += 1;
            match code {
                0x20 => accumulator = call.field(operand),
                0x15 => {
                    counter += if accumulator == operand {
                        if_true
                    } else {
                        if_false
                    }
                }
                0x35 => {
                    counter += if accumulator >= operand {
                        if_true
                    } else {
                        if_false
                    }
                }
                0x06 => {
                    return match operand {
                        0x7fff_0000 => Verdict::Allow,
                        0x8000_0000 => Verdict::KillProcess,
                        other => {
                            assert_eq!(other & 0xffff_0000, 0x0005_0000);
                            Verdict::Fail(other & 0xffff)
                        }
                    };
                }
                other => panic!("the filter holds instruction {other:#x}"),
            }
        }
    }

    struct Table {
        architecture: Architecture,
        audit: u32,
        socket: u32,
        socketpair: u32,
        refused: [(u32, u32); 12],
    }

    const TABLES: [Table; 2] = [
        Table {
            architecture: Architecture::Aarch64,
            audit: AARCH64,
            socket: 198,
            socketpair: 199,
            refused: [
                (425, 38),
                (426, 38),
                (427, 38),
                (117, 1),
                (270, 1),
                (271, 1),
                (280, 1),
                (241, 1),
                (217, 1),
                (218, 1),
                (219, 1),
                (268, 1),
            ],
        },
        Table {
            architecture: Architecture::X86_64,
            audit: X86_64,
            socket: 41,
            socketpair: 53,
            refused: [
                (425, 38),
                (426, 38),
                (427, 38),
                (101, 1),
                (310, 1),
                (311, 1),
                (321, 1),
                (298, 1),
                (248, 1),
                (249, 1),
                (250, 1),
                (308, 1),
            ],
        },
    ];

    fn verdict(table: &Table, number: u32, first_argument: u64) -> Verdict {
        judge(
            &filter(table.architecture),
            &Call {
                architecture: table.audit,
                number,
                first_argument,
            },
        )
    }

    #[test]
    fn sockets_are_made_only_in_the_unix_inet_inet6_and_netlink_families() {
        for table in &TABLES {
            for maker in [table.socket, table.socketpair] {
                for family in 0..=64_u64 {
                    let expected = if [1, 2, 10, 16].contains(&family) {
                        Verdict::Allow
                    } else {
                        Verdict::Fail(97)
                    };
                    assert_eq!(verdict(table, maker, family), expected, "family {family}");
                }
                assert_eq!(verdict(table, maker, 40), Verdict::Fail(97));
                assert_eq!(verdict(table, maker, 17), Verdict::Fail(97));
                assert_eq!(verdict(table, maker, 0xffff_ffff), Verdict::Fail(97));
                assert_eq!(verdict(table, maker, (40 << 32) | 2), Verdict::Allow);
                assert_eq!(verdict(table, maker, (2 << 32) | 40), Verdict::Fail(97));
            }
        }
    }

    #[test]
    fn every_call_but_the_refused_ones_is_allowed() {
        for table in &TABLES {
            for number in 0..1024 {
                let refused = table.refused.iter().find(|(call, _)| *call == number);
                let expected = match refused {
                    Some((_, errno)) => Verdict::Fail(*errno),
                    None if number == table.socket || number == table.socketpair => {
                        Verdict::Fail(97)
                    }
                    None if table.architecture == Architecture::X86_64 && number >= 512 => {
                        Verdict::KillProcess
                    }
                    None => Verdict::Allow,
                };
                assert_eq!(verdict(table, number, 40), expected, "call {number}");
            }
        }
    }

    #[test]
    fn a_call_through_another_system_call_table_ends_the_process() {
        for table in &TABLES {
            let program = filter(table.architecture);
            for architecture in [AARCH64, X86_64, I386, ARM, 0] {
                if architecture == table.audit {
                    continue;
                }
                for number in [0, table.socket, 359, 102] {
                    let call = Call {
                        architecture,
                        number,
                        first_argument: 2,
                    };
                    assert_eq!(judge(&program, &call), Verdict::KillProcess);
                }
            }
        }
        let x86_64 = &TABLES[1];
        for number in [
            0x4000_0000,
            0x4000_0029,
            0x4000_0209,
            0xffff_ffff,
            0x3fff_ffff,
        ] {
            assert_eq!(verdict(x86_64, number, 2), Verdict::KillProcess);
        }
        let aarch64 = &TABLES[0];
        assert_eq!(verdict(aarch64, 0xffff_ffff, 2), Verdict::Allow);
    }

    #[test]
    fn a_legacy_x32_call_without_the_x32_marker_ends_the_process_on_x86_64() {
        const X32_PTRACE: u32 = 521;
        const X32_PROCESS_VM_READV: u32 = 539;
        const X32_PROCESS_VM_WRITEV: u32 = 540;
        let x86_64 = &TABLES[1];
        for number in 512..=547 {
            assert_eq!(
                verdict(x86_64, number, 2),
                Verdict::KillProcess,
                "call {number}"
            );
        }
        for number in [X32_PTRACE, X32_PROCESS_VM_READV, X32_PROCESS_VM_WRITEV] {
            assert_eq!(verdict(x86_64, number, 2), Verdict::KillProcess);
            assert_eq!(
                verdict(x86_64, 0x4000_0000 | number, 2),
                Verdict::KillProcess
            );
        }
        assert_eq!(verdict(x86_64, 511, 2), Verdict::Allow);
        assert_eq!(verdict(x86_64, 101, 2), Verdict::Fail(1));
    }

    #[test]
    fn the_filter_is_a_whole_number_of_instructions_that_ends_in_a_verdict() {
        for (table, instructions) in TABLES.iter().zip([45, 47]) {
            let program = filter(table.architecture);
            assert_eq!(program.len(), instructions * 8);
            let last = &program[program.len() - 8..];
            assert_eq!(last, [0x06, 0, 0, 0, 0, 0, 0xff, 0x7f]);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_numbers_are_the_ones_this_kernel_uses() {
        let architecture = Architecture::of_this_build().unwrap();
        let calls = architecture.calls();
        let number = |call: libc::c_long| u32::try_from(call).unwrap();
        let value = |constant: libc::c_int| u32::try_from(constant).unwrap();
        assert_eq!(
            calls.socket_makers,
            [number(libc::SYS_socket), number(libc::SYS_socketpair)]
        );
        assert_eq!(
            calls.not_implemented,
            [
                number(libc::SYS_io_uring_setup),
                number(libc::SYS_io_uring_enter),
                number(libc::SYS_io_uring_register),
            ]
        );
        assert_eq!(
            calls.not_permitted,
            [
                number(libc::SYS_ptrace),
                number(libc::SYS_process_vm_readv),
                number(libc::SYS_process_vm_writev),
                number(libc::SYS_bpf),
                number(libc::SYS_perf_event_open),
                number(libc::SYS_add_key),
                number(libc::SYS_request_key),
                number(libc::SYS_keyctl),
                number(libc::SYS_setns),
            ]
        );
        assert_eq!(
            [super::UNIX, super::INET, super::INET6, super::NETLINK],
            [
                value(libc::AF_UNIX),
                value(libc::AF_INET),
                value(libc::AF_INET6),
                value(libc::AF_NETLINK),
            ]
        );
        assert_eq!(
            [
                super::NOT_PERMITTED,
                super::NOT_IMPLEMENTED,
                super::FAMILY_NOT_SUPPORTED
            ],
            [
                value(libc::EPERM),
                value(libc::ENOSYS),
                value(libc::EAFNOSUPPORT)
            ]
        );
        assert_eq!(
            [super::KILL_PROCESS, super::ALLOW, super::FAIL_WITH],
            [
                libc::SECCOMP_RET_KILL_PROCESS,
                libc::SECCOMP_RET_ALLOW,
                libc::SECCOMP_RET_ERRNO,
            ]
        );
        assert_eq!(
            [
                u32::from(super::LOAD_WORD),
                u32::from(super::JUMP_IF_EQUAL),
                u32::from(super::JUMP_IF_AT_LEAST),
                u32::from(super::RETURN),
            ],
            [
                libc::BPF_LD | libc::BPF_W | libc::BPF_ABS,
                libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K,
                libc::BPF_JMP | libc::BPF_JGE | libc::BPF_K,
                libc::BPF_RET | libc::BPF_K,
            ]
        );
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn every_native_x86_64_call_the_filter_names_lies_below_the_legacy_x32_range() {
        let number = |call: libc::c_long| u32::try_from(call).unwrap();
        for call in [
            libc::SYS_io_uring_setup,
            libc::SYS_io_uring_register,
            libc::SYS_futex_waitv,
            libc::SYS_set_mempolicy_home_node,
        ] {
            assert!(number(call) < super::FIRST_LEGACY_X32_CALL, "call {call}");
        }
    }
}
