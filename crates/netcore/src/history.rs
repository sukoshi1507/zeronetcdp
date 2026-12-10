//! Append-only JSON Lines history with search and CSV/JSON export.

use crate::model::Record;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub struct History {
    path: PathBuf,
    records: Vec<Record>,
    /// Lower-cased searchable text, parallel to `records`.
    index: Vec<String>,
    /// Lines that could not be read back (for example after a power cut).
    pub skipped: usize,
}

fn search_text(r: &Record) -> String {
    let n = &r.neighbor;
    let mut parts = vec![
        r.local_time(),
        r.adapter_name.clone(),
        r.adapter_mac.clone(),
        n.protocol.label().to_owned(),
        n.source_mac.clone(),
        n.chassis_id.clone(),
        n.port_id.clone(),
        n.management_ip_text(),
        n.capabilities.join(" "),
    ];
    parts.extend(
        [
            &n.system_name,
            &n.port_description,
            &n.platform,
            &n.software_version,
            &n.system_description,
            &n.vtp_domain,
        ]
        .into_iter()
        .flatten()
        .cloned(),
    );
    if let Some(vlan) = n.native_vlan {
        parts.push(format!("vlan {vlan}"));
    }
    if let Some(vlan) = n.voice_vlan {
        parts.push(format!("voice vlan {vlan}"));
    }
    parts.join("\u{1}").to_lowercase()
}

impl History {
    /// A history with nothing loaded that appends to `path`.
    pub fn empty(path: PathBuf) -> Self {
        History {
            path,
            records: Vec::new(),
            index: Vec::new(),
            skipped: 0,
        }
    }

    /// Loads `path`; a missing file is an empty history.
    pub fn open(path: PathBuf) -> io::Result<Self> {
        let mut history = History::empty(path);
        let file = match File::open(&history.path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(history),
            Err(e) => return Err(e),
        };
        for line in BufReader::new(file).split(b'\n') {
            let line = line?;
            if line.is_empty() {
                continue;
            }
            match serde_json::from_slice::<Record>(&line) {
                Ok(r) => history.remember(r),
                Err(_) => history.skipped += 1,
            }
        }
        Ok(history)
    }

    fn remember(&mut self, record: Record) {
        self.index.push(search_text(&record));
        self.records.push(record);
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Oldest first.
    pub fn records(&self) -> &[Record] {
        &self.records
    }

    /// Keeps the record in memory even when writing it to disk fails.
    pub fn append(&mut self, record: Record) -> io::Result<()> {
        let written = self.write(&record);
        self.remember(record);
        written
    }

    fn write(&self, record: &Record) -> io::Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(&self.path)?;
        let mut line = Vec::new();
        // Never glue a record onto a partially written previous line.
        if file.seek(SeekFrom::End(0))? > 0 {
            file.seek(SeekFrom::End(-1))?;
            let mut last = [0];
            file.read_exact(&mut last)?;
            if last[0] != b'\n' {
                line.push(b'\n');
            }
        }
        serde_json::to_writer(&mut line, record)?;
        line.push(b'\n');
        file.write_all(&line)
    }

    pub fn clear(&mut self) -> io::Result<()> {
        match fs::remove_file(&self.path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        self.records.clear();
        self.index.clear();
        self.skipped = 0;
        Ok(())
    }

    /// Indices of records containing every whitespace-separated term, newest first.
    pub fn search(&self, query: &str) -> Vec<usize> {
        let query = query.to_lowercase();
        let terms: Vec<&str> = query.split_whitespace().collect();
        (0..self.records.len())
            .rev()
            .filter(|&i| terms.iter().all(|t| self.index[i].contains(t)))
            .collect()
    }
}

/// Quotes a CSV field. Values come from the network, so anything a spreadsheet
/// would evaluate as a formula is prefixed with an apostrophe.
pub(crate) fn csv_field(value: &str) -> String {
    let guard = if value.starts_with(['=', '+', '-', '@', '\t', '\r', '\n']) {
        "'"
    } else {
        ""
    };
    format!("\"{guard}{}\"", value.replace('"', "\"\""))
}

pub fn write_csv<'a>(
    out: impl Write,
    records: impl IntoIterator<Item = &'a Record>,
) -> io::Result<()> {
    let mut out = BufWriter::new(out);
    // BOM so that Excel reads UTF-8.
    out.write_all("\u{FEFF}".as_bytes())?;
    out.write_all(
        b"timestamp_utc,adapter,adapter_mac,protocol,system_name,chassis_id,port_id,\
port_description,native_vlan,management_ips,platform,system_description,vtp_domain,\
capabilities,source_mac,ttl,simulated,software_version,voice_vlan,poe_class,\
poe_available_mw,poe_requested_mw,raw_frame\r\n",
    )?;
    for r in records {
        let n = &r.neighbor;
        let opt = |v: &Option<String>| v.clone().unwrap_or_default();
        let poe = |f: fn(&crate::model::Poe) -> Option<u32>| {
            n.poe
                .as_ref()
                .and_then(f)
                .map(|v| v.to_string())
                .unwrap_or_default()
        };
        let row = [
            r.timestamp.to_rfc3339(),
            r.adapter_name.clone(),
            r.adapter_mac.clone(),
            n.protocol.label().to_owned(),
            opt(&n.system_name),
            n.chassis_id.clone(),
            n.port_id.clone(),
            opt(&n.port_description),
            n.native_vlan.map(|v| v.to_string()).unwrap_or_default(),
            n.management_ips.join("; "),
            opt(&n.platform),
            opt(&n.system_description),
            opt(&n.vtp_domain),
            n.capabilities.join("; "),
            n.source_mac.clone(),
            n.ttl.to_string(),
            r.simulated.to_string(),
            opt(&n.software_version),
            n.voice_vlan.map(|v| v.to_string()).unwrap_or_default(),
            poe(|p| p.class.map(u32::from)),
            poe(|p| p.available_mw),
            poe(|p| p.requested_mw),
            r.raw_frame.clone(),
        ];
        let line = row.map(|v| csv_field(&v)).join(",");
        write!(out, "{line}\r\n")?;
    }
    out.flush()
}

pub fn write_json<'a>(
    out: impl Write,
    records: impl IntoIterator<Item = &'a Record>,
) -> io::Result<()> {
    let records: Vec<&Record> = records.into_iter().collect();
    let mut out = BufWriter::new(out);
    serde_json::to_writer_pretty(&mut out, &records)?;
    out.flush()
}
