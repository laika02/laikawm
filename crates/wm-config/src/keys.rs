use xkbcommon::xkb;

/// Which physical modifier `Mod` stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModKey {
    Alt,
    Super,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Mods {
    /// `Mod`, whatever it stands for.
    pub primary: bool,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub logo: bool,
}

impl Mods {
    /// Replaces the modifier that `Mod` stands for by `primary`, so that
    /// configured and pressed combinations compare equal.
    pub fn normalized(mut self, mod_key: ModKey) -> Self {
        let own = match mod_key {
            ModKey::Alt => &mut self.alt,
            ModKey::Super => &mut self.logo,
        };
        self.primary |= std::mem::take(own);
        self
    }
}

/// A key combination. `sym` is the keysym the key has without Shift.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key {
    pub mods: Mods,
    pub sym: u32,
}

impl Key {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut mods = Mods::default();
        let mut parts = text.split('+').peekable();
        while let Some(part) = parts.next() {
            if parts.peek().is_none() {
                let sym = xkb::keysym_from_name(part, xkb::KEYSYM_CASE_INSENSITIVE).raw();
                if sym == xkb::keysyms::KEY_NoSymbol {
                    return Err(format!("unknown key '{part}' (names as shown by wev or xev)"));
                }
                return Ok(Self { mods, sym });
            }
            let flag = match part.to_ascii_lowercase().as_str() {
                "mod" => &mut mods.primary,
                "shift" => &mut mods.shift,
                "ctrl" | "control" => &mut mods.ctrl,
                "alt" => &mut mods.alt,
                "super" => &mut mods.logo,
                _ => return Err(format!("unknown modifier '{part}'")),
            };
            if std::mem::replace(flag, true) {
                return Err(format!("modifier '{part}' is given twice"));
            }
        }
        Err("empty key".into())
    }
}
