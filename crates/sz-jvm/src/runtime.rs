//! [`Jvm`]: the running game's JVM with its measured layout, read from outside.
//!
//! Classes, their names and their superclasses live here; fields are in
//! [`crate::fields`], values of fields and objects in [`crate::values`].
//!
//! References are snapshots: the garbage collector can move an object between
//! two reads, so readers check what they can (class words, string classes).

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;

use sz_emulator::{Emulator, Registers};
use sz_process::{LiveModule, Process};

use crate::memory::Memory;
use crate::{Error, Layout, LoadedClass, Result, names, system_loader_classes};

/// Vtable slots whose code passes the class's own name `Symbol` through a
/// register, seen on analysed builds; tried first, every other slot after them.
const NAME_SLOT_HINTS: [u32; 3] = [6, 8, 32];
const NAME_SLOT_LIMIT: u32 = 64;

/// Loaded classes the name slot is proven on.
const NAME_SLOT_PROOF: usize = 3;

/// Layout helper of a `Klass`: the top two bits tell arrays from instance classes.
const OBJECT_ARRAY: u32 = 2;
const PRIMITIVE_ARRAY: u32 = 3;

pub struct Jvm {
    pub(crate) process: Process,
    pub(crate) layout: Layout,
    /// `jvm.dll` in memory: vtable entries outside it are not methods of the JVM.
    pub(crate) code: std::ops::Range<u64>,
    classes: Vec<LoadedClass>,
    /// Internal names (`a/b/C`) of loaded classes → `Klass`.
    by_name: HashMap<String, u64>,
    by_address: HashMap<u64, String>,
    threads: Vec<u64>,
    /// Thread environment of the last successful emulation, tried first.
    preferred_thread: Cell<Option<u64>>,
    name_slot: OnceCell<u32>,
    names: RefCell<HashMap<u64, Option<String>>>,
    /// `java.lang.String` and `byte[]`: a string reference must have these classes.
    pub(crate) string_klass: u64,
    pub(crate) byte_array_klass: u64,
    /// Word of a `FieldInfo` record with the high half of large field offsets, once measured.
    pub(crate) field_offset_high: Cell<Option<u32>>,
    pub(crate) fields: RefCell<HashMap<u64, std::rc::Rc<[crate::Field]>>>,
    /// Constant pool of each `Klass` looked up: finding one is an emulation.
    pub(crate) pools: RefCell<HashMap<u64, u64>>,
}

impl Jvm {
    /// Read the system loader's classes and prepare to read the rest.
    ///
    /// # Errors
    ///
    /// The classes cannot be read with this layout.
    pub fn open(process: Process, jvm: &LiveModule, layout: Layout) -> Result<Self> {
        let classes = system_loader_classes(&process, jvm, &layout)?;
        let threads = process.thread_environments()?;

        let by_name: HashMap<String, u64> = classes
            .iter()
            .map(|class| (class.name.replace('.', "/"), class.address))
            .collect();
        let by_address = by_name
            .iter()
            .map(|(name, &address)| (address, name.clone()))
            .collect();

        // A loaded class's cached name is a String; its value is a byte[].
        let memory = Memory::new(&process);
        let sample = classes
            .iter()
            .find(|class| !class.name.starts_with('['))
            .ok_or_else(|| Error::Classes("the system loader has no instance classes".into()))?;
        let narrow =
            |value: Option<u32>| value.map(|value| u64::from(value) << layout.narrow_shift);
        let mirror = memory.u64(sample.address + u64::from(layout.klass_mirror));
        let name =
            narrow(mirror.and_then(|mirror| memory.u32(mirror + u64::from(layout.mirror_name))));
        let string_klass = narrow(name.and_then(|name| memory.u32(name + 8)));
        let value = narrow(name.and_then(|name| memory.u32(name + u64::from(layout.string_value))));
        let byte_array_klass = narrow(value.and_then(|value| memory.u32(value + 8)));
        let (Some(string_klass), Some(byte_array_klass)) = (string_klass, byte_array_klass) else {
            return Err(Error::Classes(
                "cannot read the class of class names".into(),
            ));
        };
        drop(memory);

        Ok(Self {
            code: jvm.base()..jvm.base() + u64::from(jvm.size()),
            classes,
            by_name,
            by_address,
            threads,
            preferred_thread: Cell::new(None),
            name_slot: OnceCell::new(),
            names: RefCell::new(HashMap::new()),
            string_klass,
            byte_array_klass,
            field_offset_high: Cell::new(None),
            fields: RefCell::new(HashMap::new()),
            pools: RefCell::new(HashMap::new()),
            process,
            layout,
        })
    }

    /// The game process, for reads outside the JVM's structures.
    #[must_use]
    pub fn process(&self) -> &Process {
        &self.process
    }

    #[must_use]
    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// Classes of the system loader, sorted by name.
    #[must_use]
    pub fn classes(&self) -> &[LoadedClass] {
        &self.classes
    }

    /// `Klass` of a class by name (`a.b.C` or `a/b/C`) or by address (`0x…`).
    ///
    /// # Errors
    ///
    /// No loaded class has that name, or the address is not a number.
    pub fn find_class(&self, text: &str) -> Result<u64> {
        if let Some(&address) = self.by_name.get(&text.replace('.', "/")) {
            return Ok(address);
        }
        text.strip_prefix("0x")
            .and_then(|digits| u64::from_str_radix(digits, 16).ok())
            .ok_or_else(|| {
                Error::Classes(format!(
                    "{text} is not a class of the system loader; for a JDK class pass its Klass address"
                ))
            })
    }

    /// Internal name of any `Klass`: loaded classes, arrays, JDK classes.
    ///
    /// JDK classes often have no cached mirror name, and the protector hides
    /// `Klass::_name`; then the JVM's own code is emulated until the name
    /// `Symbol` reaches a register.
    pub fn class_name(&self, klass: u64) -> Option<String> {
        if let Some(name) = self.by_address.get(&klass) {
            return Some(name.clone());
        }
        if let Some(name) = self.names.borrow().get(&klass) {
            return name.clone();
        }

        let name = self.read_class_name(klass);
        self.names.borrow_mut().insert(klass, name.clone());
        name
    }

    /// [`class_name`](Self::class_name), or `<Klass 0x…>` when it cannot be read.
    #[must_use]
    pub fn class_label(&self, klass: u64) -> String {
        self.class_name(klass)
            .unwrap_or_else(|| format!("<Klass {klass:#x}>"))
    }

    fn read_class_name(&self, klass: u64) -> Option<String> {
        let memory = Memory::new(&self.process);
        let layout_helper = memory.u32(klass + 8)?;

        match layout_helper >> 30 {
            PRIMITIVE_ARRAY => primitive_array_name((layout_helper >> 8) & 0xff).map(str::to_owned),
            OBJECT_ARRAY => {
                let element = memory.u64(klass + u64::from(self.layout.klass_array_element))?;
                let element = self.class_name(element)?;
                Some(if element.starts_with('[') {
                    format!("[{element}")
                } else {
                    format!("[L{element};")
                })
            }
            _ => self
                .mirror_name(&memory, klass)
                .or_else(|| self.emulated_name(klass)),
        }
    }

    /// The cached `java.lang.Class.name` of the class's mirror.
    fn mirror_name(&self, memory: &Memory, klass: u64) -> Option<String> {
        let layout = &self.layout;
        let mirror = memory
            .u64(klass + u64::from(layout.klass_mirror))
            .filter(|&m| m != 0)?;
        let name = memory
            .u32(mirror + u64::from(layout.mirror_name))
            .filter(|&n| n != 0)?;
        crate::values::string_at(memory, layout, u64::from(name) << layout.narrow_shift)
            .map(|name| name.replace('.', "/"))
    }

    fn emulated_name(&self, klass: u64) -> Option<String> {
        let slot = self.name_slot()?;
        self.first_symbol(klass, slot)
    }

    /// The vtable slot that yields the class name, proven on loaded classes.
    fn name_slot(&self) -> Option<u32> {
        if let Some(&slot) = self.name_slot.get() {
            return Some(slot);
        }

        let known: Vec<&LoadedClass> = self
            .classes
            .iter()
            .filter(|class| !class.name.starts_with('['))
            .take(NAME_SLOT_PROOF)
            .collect();
        let order = NAME_SLOT_HINTS
            .into_iter()
            .chain((0..NAME_SLOT_LIMIT).filter(|slot| !NAME_SLOT_HINTS.contains(slot)));

        let slot = order.into_iter().find(|&slot| {
            known.iter().all(|class| {
                self.first_symbol(class.address, slot).as_deref()
                    == Some(&class.name.replace('.', "/"))
            })
        })?;
        Some(*self.name_slot.get_or_init(|| slot))
    }

    /// The first text that looks like a class name to reach a register in vtable `slot`.
    fn first_symbol(&self, klass: u64, slot: u32) -> Option<String> {
        let header = u64::from(self.layout.symbol_header);
        self.emulate(klass, slot, |memory, registers| {
            registers.iter().find_map(|&value| {
                if !(0x10000..1 << 47).contains(&value) {
                    return None;
                }
                let length = memory
                    .u16(value)
                    .filter(|length| (1..=512).contains(length))?;
                let bytes = memory.read(value + header, usize::from(length))?;
                names::is_symbol_text(&bytes).then(|| String::from_utf8_lossy(&bytes).into_owned())
            })
        })
    }

    /// The superclass chain of `klass`, starting with `klass` itself.
    #[must_use]
    pub fn superclasses(&self, klass: u64) -> Vec<u64> {
        let memory = Memory::new(&self.process);
        let mut chain = Vec::new();
        let mut current = klass;

        while current != 0 && !chain.contains(&current) {
            chain.push(current);
            current = memory
                .u64(current + u64::from(self.layout.klass_super))
                .unwrap_or(0);
        }
        chain
    }

    /// Emulate vtable `slot` of `klass` until `stop` gives a value.
    ///
    /// Each call reads the game anew: heap and metadata change between calls.
    pub(crate) fn emulate<T>(
        &self,
        klass: u64,
        slot: u32,
        mut stop: impl FnMut(&Memory, &Registers) -> Option<T>,
    ) -> Option<T> {
        let memory = Memory::new(&self.process);
        let vtable = memory.u64(klass)?;
        let entry = memory
            .u64(vtable + 8 * u64::from(slot))
            .filter(|entry| self.code.contains(entry))?;

        let emulator = self.emulator(&memory);
        let value = emulator.run(entry, klass, |registers| stop(&memory, registers));
        self.keep_thread(&emulator);
        value
    }

    /// An emulator over `memory` that tries the thread environment that worked last first.
    pub(crate) fn emulator<'m>(&self, memory: &'m Memory<'m>) -> Emulator<'m> {
        let threads = self
            .preferred_thread
            .get()
            .into_iter()
            .chain(self.threads.iter().copied())
            .collect();
        Emulator::new(memory, threads)
    }

    /// Remember the thread environment `emulator` succeeded in, if any.
    pub(crate) fn keep_thread(&self, emulator: &Emulator) {
        if let Some(thread) = emulator.thread() {
            self.preferred_thread.set(Some(thread));
        }
    }
}

/// `[I` and the like from the `BasicType` in a primitive array's layout helper.
fn primitive_array_name(basic_type: u32) -> Option<&'static str> {
    Some(match basic_type {
        4 => "[Z",
        5 => "[C",
        6 => "[F",
        7 => "[D",
        8 => "[B",
        9 => "[S",
        10 => "[I",
        11 => "[J",
        _ => return None,
    })
}
