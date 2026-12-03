//! [`Target`] in the running game: reads through the JVM's process, writes
//! through a [`Writer`] opened on the same run.

use sz_jvm::Jvm;
use sz_process::Writer;

use crate::apply::Target;
use crate::{Error, Result};

pub struct Game<'j> {
    jvm: &'j Jvm,
    writer: Writer,
}

impl<'j> Game<'j> {
    /// # Errors
    ///
    /// The process cannot be opened for writing, or it is another run of the game.
    pub fn open(jvm: &'j Jvm) -> Result<Self> {
        let process = jvm.process();
        let writer = Writer::open(process.pid())?;
        if writer.created()? != process.created()? {
            return Err(Error::Refused(
                "the process for writing is another run of the game".to_owned(),
            ));
        }
        Ok(Self { jvm, writer })
    }

    fn u64(&self, address: u64) -> Result<u64> {
        let bytes = self.jvm.process().read(address, 8)?;
        Ok(u64::from_le_bytes(bytes.try_into().expect("8 bytes read")))
    }
}

impl Target for Game<'_> {
    fn read(&self, address: u64, length: usize) -> Result<Vec<u8>> {
        Ok(self.jvm.process().read(address, length)?)
    }

    fn write(&self, address: u64, bytes: &[u8]) -> Result<()> {
        Ok(self.writer.write(address, bytes)?)
    }

    fn hold(&self, method: u64, address: u64) -> Result<Option<String>> {
        let layout = self.jvm.layout();
        if self.u64(method + u64::from(layout.method_code))? != 0 {
            return Ok(Some(
                "compiled by the JIT: its code would stay the old one".to_owned(),
            ));
        }
        let const_method = self.u64(method + u64::from(layout.method_const_method))?;
        if const_method + u64::from(layout.const_method_code) != address {
            return Ok(Some("its code moved".to_owned()));
        }
        Ok(None)
    }
}
