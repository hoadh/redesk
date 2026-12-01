//! Additive-schema guarantee: an "older" reader/writer (this build, fed files that contain keys
//! it does not know) keeps unknown top-level and nested keys through load -> edit -> save.
//! 1,000 cases from a seeded generator (reproducible; the seed is printed on failure).

use redesk_core::profile::{Profile, Protocol, SshAuthMethod, VncEncoding};
use toml::{Table, Value};

/// xorshift64* (deterministic, dependency-free).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + self.below((hi - lo + 1) as u64) as i64
    }
    fn flip(&mut self) -> bool {
        self.below(2) == 0
    }
    fn string(&mut self) -> String {
        const POOL: &[&str] = &[
            "a", "Z", "7", " ", "\"", "\\", "\n", "\t", "é", "日", "😀", "'", "=", "[", ".",
        ];
        (0..self.below(12))
            .map(|_| POOL[self.below(POOL.len() as u64) as usize])
            .collect()
    }
    fn key(&mut self) -> String {
        format!(
            "x_{}_{}",
            self.below(1000),
            self.string().replace(['\n', '\t'], "")
        )
    }
    /// Random TOML value; depth-limited. No datetimes/NaN (covered by a unit test).
    fn value(&mut self, depth: u32) -> Value {
        match self.below(if depth == 0 { 4 } else { 6 }) {
            0 => Value::String(self.string()),
            1 => Value::Integer(self.range(-1_000_000, 1_000_000)),
            2 => Value::Boolean(self.flip()),
            3 => Value::Float(self.range(-4000, 4000) as f64 / 4.0),
            4 => Value::Array(
                (0..self.below(4))
                    .map(|_| Value::Integer(self.range(0, 99)))
                    .collect(),
            ),
            _ => Value::Table(self.table(depth - 1)),
        }
    }
    fn table(&mut self, depth: u32) -> Table {
        (0..self.below(4))
            .map(|_| (self.key(), self.value(depth)))
            .collect()
    }
}

fn random_profile(rng: &mut Rng) -> Profile {
    let protocol = Protocol::ALL[rng.below(3) as usize];
    let mut p = Profile::new(
        format!("n{}", rng.string()),
        protocol,
        format!("h{}.example", rng.below(999)),
    );
    p.port = rng.range(1, 65535) as u16;
    p.username = rng.string().replace(['\n', '\t'], "");
    p.tags = (0..rng.below(4)).map(|i| format!("t{i}")).collect();
    match protocol {
        Protocol::Rdp => {
            let s = p.rdp.as_mut().unwrap();
            s.width = rng.range(640, 7680) as u32;
            s.nla_required = rng.flip();
        }
        Protocol::Vnc => {
            let s = p.vnc.as_mut().unwrap();
            s.quality = rng.range(0, 9) as u8;
            s.encoding = if rng.flip() {
                VncEncoding::Tight
            } else {
                VncEncoding::Zrle
            };
        }
        Protocol::Ssh => {
            let s = p.ssh.as_mut().unwrap();
            s.auth_method = SshAuthMethod::Key;
            s.scrollback_lines = rng.range(0, 100_000) as u32;
        }
    }
    p
}

fn settings_key(p: Protocol) -> &'static str {
    p.as_str()
}

#[test]
fn unknown_fields_survive_edit_and_save_1000_cases() {
    const SEED: u64 = 0x5EED_2026_1201;
    let mut rng = Rng(SEED);
    for case in 0..1000 {
        let original = random_profile(&mut rng);
        let protocol = original.protocol;
        let mut table: Table = Value::try_from(&original).unwrap().try_into().unwrap();

        // What a newer build might have written: unknown keys at the top and inside [proto].
        let unknown_top = rng.table(2);
        let unknown_nested = rng.table(2);
        for (k, v) in &unknown_top {
            table.insert(k.clone(), v.clone());
        }
        let proto_table = table
            .get_mut(settings_key(protocol))
            .and_then(Value::as_table_mut)
            .unwrap();
        for (k, v) in &unknown_nested {
            proto_table.insert(k.clone(), v.clone());
        }
        let text = toml::to_string_pretty(&table).unwrap();

        // Older build: load, edit typed fields only, save.
        let mut loaded = Profile::from_toml_str(&text)
            .unwrap_or_else(|e| panic!("seed {SEED:#x} case {case}: load failed: {e}\n{text}"));
        assert_eq!(
            loaded.extra, unknown_top,
            "seed {SEED:#x} case {case}: top-level extra"
        );
        loaded.name = format!("{}-edited", loaded.name);
        loaded.port = if loaded.port == 1 { 2 } else { loaded.port - 1 };
        let saved = loaded.to_toml_string().unwrap();

        let out: Table = saved.parse().unwrap();
        for (k, v) in &unknown_top {
            assert_eq!(
                out.get(k),
                Some(v),
                "seed {SEED:#x} case {case}: lost top-level {k}"
            );
        }
        let out_proto = out[settings_key(protocol)].as_table().unwrap();
        for (k, v) in &unknown_nested {
            assert_eq!(
                out_proto.get(k),
                Some(v),
                "seed {SEED:#x} case {case}: lost nested {k}"
            );
        }
        // Typed edits applied, typed fields intact.
        assert_eq!(out["name"].as_str(), Some(loaded.name.as_str()));
        assert_eq!(out["port"].as_integer(), Some(i64::from(loaded.port)));
        assert_eq!(out["host"].as_str(), Some(original.host.as_str()));
        assert_eq!(out["schema_origin"].as_str(), Some("redesk-win"));

        // Re-reading what we wrote is stable.
        let again = Profile::from_toml_str(&saved).unwrap();
        assert_eq!(
            again, loaded,
            "seed {SEED:#x} case {case}: unstable round trip"
        );
    }
}

#[test]
fn newer_version_and_foreign_origin_are_written_back_unchanged() {
    let mut p = Profile::new("n", Protocol::Rdp, "h");
    p.schema_version = 7;
    p.schema_origin = "redesk-mac".into();
    p.extra.insert("future".into(), Value::Boolean(true));
    let back = Profile::from_toml_str(&p.to_toml_string().unwrap()).unwrap();
    assert_eq!(back, p);
    assert_eq!(
        (back.schema_version, back.schema_origin.as_str()),
        (7, "redesk-mac")
    );
}
