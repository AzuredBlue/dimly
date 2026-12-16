use windows::core::Result;

pub trait Brightness: Send {
    /// Current brightness in percent (0-100).
    fn get(&mut self) -> Result<u32>;
    /// Sets brightness in percent (0-100).
    fn set(&mut self, percent: u32) -> Result<()>;
}

pub struct Display {
    pub name: String,
    pub backend: Box<dyn Brightness>,
}
