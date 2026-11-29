//! Import of the Zenodo CPP-BT `Reden_Gesamt` CSV (zipped or plain).
//! Format notes: docs/zenodo-cpp-bt.md.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use rusqlite::{Connection, params};

/// Phrases that indicate chair (Präsidium) remarks leaked into a speech text.
const CHAIR_PHRASES: &[&str] = &[
    "Das Wort hat ",
    "Ich erteile das Wort",
    "Ich schließe die Aussprache",
    "Gestatten Sie eine Zwischenfrage",
    "Erlauben Sie eine Zwischenfrage",
    "Lassen Sie eine Zwischenfrage",
    "Ihre Redezeit ist",
    "Wir kommen zur Abstimmung",
    "schließe ich die Aussprache",
];

pub struct ImportOptions {
    pub min_wahlperiode: u16,
}

/// Column positions, resolved from the CSV header so column order doesn't matter.
struct Cols {
    rede_id: usize,
    wahlperiode: usize,
    sitzung_nr: usize,
    sitzung_datum: usize,
    rede_text: usize,
    rede_zitate: usize,
    rede_kommentare: usize,
    redner_id: usize,
    redner_titel: usize,
    redner_vorname: usize,
    redner_namenszusatz: usize,
    redner_nachname: usize,
    redner_fraktion: usize,
    redner_rolle_lang: usize,
    redner_rolle_kurz: usize,
    tokens: usize,
    version: usize,
}

impl Cols {
    fn from_header(h: &csv::StringRecord) -> Result<Self> {
        let col = |name: &str| {
            h.iter()
                .position(|c| c == name)
                .ok_or_else(|| anyhow!("column `{name}` missing in CSV header"))
        };
        Ok(Cols {
            rede_id: col("rede_id")?,
            wahlperiode: col("wahlperiode")?,
            sitzung_nr: col("sitzung_nr")?,
            sitzung_datum: col("sitzung_datum")?,
            rede_text: col("rede_text")?,
            rede_zitate: col("rede_zitate")?,
            rede_kommentare: col("rede_kommentare")?,
            redner_id: col("redner_id")?,
            redner_titel: col("redner_titel")?,
            redner_vorname: col("redner_vorname")?,
            redner_namenszusatz: col("redner_namenszusatz")?,
            redner_nachname: col("redner_nachname")?,
            redner_fraktion: col("redner_fraktion")?,
            redner_rolle_lang: col("redner_rolle_lang")?,
            redner_rolle_kurz: col("redner_rolle_kurz")?,
            tokens: col("tokens")?,
            version: col("version")?,
        })
    }
}

/// R exports missing values as `NA`; some fields are empty instead.
fn opt(s: &str) -> Option<&str> {
    let s = s.trim();
    (!s.is_empty() && s != "NA").then_some(s)
}

/// Clean up role strings: soft hyphens, embedded newlines/indentation, stray spaces
/// (the source has e.g. "B undesministerin" and "Staats\u{ad}sekretärin").
pub fn normalize_role(role: &str) -> String {
    let s = role.replace('\u{ad}', "");
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    s.replace("B undes", "Bundes")
}

/// Classify a (normalized) role string:
/// - `regierung`: federal government (Kanzler, Minister, Staatssekretäre, Staatsminister,
///   Beauftragte/Koordinatoren der Bundesregierung) — their speeches carry no Fraktion
/// - `bundesrat`: Länder representatives (Ministerpräsident, Land ministers, Senatoren, …)
/// - `chair`: presiding officers (Präsident/in, Vizepräsident/in, Alterspräsident)
/// - `other`: Wehrbeauftragte, Bundespräsident, foreign guests, …
pub fn role_kind(role: &str) -> &'static str {
    let r = role;
    let starts = |p: &str| r.starts_with(p);
    if starts("Präsident der") {
        "other" // foreign guest, e.g. "Präsident der Assemblée nationale"
    } else if starts("Präsidentin des Bundesrates") || starts("Präsident des Bundesrates") {
        "bundesrat"
    } else if starts("Präsident") || starts("Vizepräsident") || starts("Alterspräsident") {
        "chair"
    } else if r.contains("Bundeskanzler")
        || r.contains("Bundesminister")
        || r.contains("Staatssekretär")
        || r.contains("Bundesregierung")
        || starts("Staatsminister im")
        || starts("Staatsministerin im")
        || starts("Staatsminister beim")
        || starts("Staatsministerin beim")
        || starts("Staatsminister bei")
        || starts("Staatsministerin bei")
    {
        "regierung"
    } else if r.contains('(')
        || starts("Ministerpräsident")
        || starts("Senator")
        || starts("Bürgermeister")
        || starts("Erster Bürgermeister")
        || starts("Regierender Bürgermeister")
        || matches!(r, "Minister" | "Ministerin" | "Staatsminister" | "Staatsministerin")
    {
        // Bare "Minister"/"Staatsminister" without "Bundes…"/"im …" are Land ministers.
        "bundesrat"
    } else {
        "other"
    }
}

fn chair_suspect(text: &str) -> bool {
    CHAIR_PHRASES.iter().any(|p| text.contains(p))
}

fn speaker_name(rec: &csv::StringRecord, c: &Cols) -> Option<String> {
    let parts: Vec<&str> = [
        c.redner_titel,
        c.redner_vorname,
        c.redner_namenszusatz,
        c.redner_nachname,
    ]
    .iter()
    .filter_map(|&i| opt(&rec[i]))
    .collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// Open the input as a reader over the CSV bytes: first entry of a .zip, or the file itself.
fn with_csv_reader<T>(file: &Path, f: impl FnOnce(&mut dyn Read) -> Result<T>) -> Result<T> {
    let fh = File::open(file).with_context(|| format!("opening {}", file.display()))?;
    let is_zip = file
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"));
    if is_zip {
        let mut archive = zip::ZipArchive::new(BufReader::new(fh)).context("reading zip")?;
        let idx = (0..archive.len())
            .find(|&i| {
                archive
                    .by_index(i)
                    .ok()
                    .and_then(|e| e.name().ok().map(|n| n.ends_with(".csv")))
                    .unwrap_or(false)
            })
            .ok_or_else(|| anyhow!("no .csv entry in {}", file.display()))?;
        let mut entry = archive.by_index(idx)?;
        f(&mut entry)
    } else {
        f(&mut BufReader::new(fh))
    }
}

pub struct ImportStats {
    pub read: usize,
    pub imported: usize,
    pub skipped_wp: usize,
    pub comments: usize,
    pub quotes: usize,
}

pub fn import(conn: &mut Connection, file: &Path, opts: &ImportOptions) -> Result<ImportStats> {
    let start = Instant::now();
    let mut stats = ImportStats {
        read: 0,
        imported: 0,
        skipped_wp: 0,
        comments: 0,
        quotes: 0,
    };
    let tx = conn.transaction()?;
    // Idempotent: replace any previous Zenodo import.
    tx.execute("DELETE FROM speech WHERE source LIKE 'zenodo-%'", [])?;

    with_csv_reader(file, |r| {
        let mut rdr = csv::ReaderBuilder::new().has_headers(true).from_reader(r);
        let c = Cols::from_header(rdr.headers()?)?;
        let mut ins_speech = tx.prepare(
            "INSERT INTO speech (id, rede_id, source, wahlperiode, session, date, speaker_id, speaker_name,
                fraktion, party, role, role_kind, chair_suspect, text, n_tokens_src)
             VALUES ('zen:' || ?1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?9, ?10, ?11, ?12, ?13)",
        )?;
        let mut ins_comment =
            tx.prepare("INSERT INTO comment (speech_id, seq, text) VALUES (?1, ?2, ?3)")?;
        let mut ins_quote =
            tx.prepare("INSERT INTO quote (speech_id, seq, text) VALUES (?1, ?2, ?3)")?;

        let mut rec = csv::StringRecord::new();
        while rdr.read_record(&mut rec)? {
            stats.read += 1;
            let wp: u16 = rec[c.wahlperiode]
                .parse()
                .with_context(|| format!("bad wahlperiode on record {}", stats.read))?;
            if wp < opts.min_wahlperiode {
                stats.skipped_wp += 1;
                continue;
            }
            let id = &rec[c.rede_id];
            if opt(id).is_none() {
                bail!("record {} has no rede_id", stats.read);
            }
            let source = format!("zenodo-{}", opt(&rec[c.version]).unwrap_or("unknown"));
            let text = opt(&rec[c.rede_text]).unwrap_or("");
            let role = opt(&rec[c.redner_rolle_lang])
                .or_else(|| opt(&rec[c.redner_rolle_kurz]))
                .map(normalize_role);
            ins_speech.execute(params![
                id,
                source,
                wp,
                rec[c.sitzung_nr].parse::<u32>().context("bad sitzung_nr")?,
                &rec[c.sitzung_datum],
                opt(&rec[c.redner_id]),
                speaker_name(&rec, &c),
                opt(&rec[c.redner_fraktion]),
                role,
                role.as_deref().map(role_kind),
                chair_suspect(text),
                text,
                rec[c.tokens].parse::<i64>().ok(),
            ])?;
            for (seq, k) in opt(&rec[c.rede_kommentare])
                .into_iter()
                .flat_map(|s| s.split('|'))
                .filter_map(opt)
                .enumerate()
            {
                ins_comment.execute(params![format!("zen:{id}"), seq as i64, k])?;
                stats.comments += 1;
            }
            for (seq, q) in opt(&rec[c.rede_zitate])
                .into_iter()
                .flat_map(|s| s.split('|'))
                .filter_map(opt)
                .enumerate()
            {
                ins_quote.execute(params![format!("zen:{id}"), seq as i64, q])?;
                stats.quotes += 1;
            }
            stats.imported += 1;
            if stats.imported % 10_000 == 0 {
                eprintln!("  {} speeches…", stats.imported);
            }
        }
        Ok(())
    })?;

    infer_parties(&tx)?;
    tx.commit()?;
    eprintln!("import finished in {:.1}s", start.elapsed().as_secs_f64());
    Ok(stats)
}

/// Curated party groups for speakers who never speak with a Fraktion (non-MP ministers,
/// pseudo-IDs 99999…). Embedded so the binary works from any directory.
const SPEAKER_PARTIES_CSV: &str = include_str!("../config/speaker_parties.csv");

/// Speakers without a Fraktion (government members, Bundesrat, chair) get, in order:
/// the curated mapping, the Fraktion they most often speak for in the same WP, in any WP,
/// else a placeholder group by role kind.
/// Curated name-based party groups for Fraktion-less (government) speakers in the old text
/// format, which has no speaker ids. Applied last; wins over inference.
const SPEAKER_PARTIES_NAMES_CSV: &str = include_str!("../config/speaker_parties_names.csv");

fn apply_name_overrides(conn: &Connection) -> Result<()> {
    let mut rdr = csv::Reader::from_reader(SPEAKER_PARTIES_NAMES_CSV.as_bytes());
    let mut upd = conn.prepare(
        "UPDATE speech SET party = ?4, party_inferred = 1
         WHERE fraktion IS NULL AND speaker_id IS NULL AND wahlperiode BETWEEN ?2 AND ?3
           AND TRIM(REPLACE(REPLACE(REPLACE(speaker_name, 'Dr. ', ''), 'Prof. ', ''), 'h. c. ', '')) = ?1",
    )?;
    for rec in rdr.records() {
        let rec = rec?;
        let wp_from: i64 = rec[1].trim().parse()?;
        let wp_to: i64 = rec[2].trim().parse()?;
        upd.execute(params![rec[0].trim(), wp_from, wp_to, rec[3].trim()])?;
    }
    Ok(())
}

/// Fraktion memberships per MdB and WP from the MdB-Stammdaten (filled by `parse --archive`
/// when the Stammdaten are present; empty otherwise). `seq` = order in the Stammdaten.
pub const MDB_FRAKTION_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS mdb_fraktion (
    id          TEXT NOT NULL,
    wahlperiode INTEGER NOT NULL,
    seq         INTEGER NOT NULL,
    fraktion    TEXT NOT NULL,
    PRIMARY KEY (id, wahlperiode, seq)
) WITHOUT ROWID;";

pub fn infer_parties(conn: &Connection) -> Result<()> {
    conn.execute_batch(MDB_FRAKTION_SCHEMA)?;
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS speaker_party (speaker_id TEXT PRIMARY KEY, party TEXT NOT NULL);
         DELETE FROM speaker_party;",
    )?;
    let mut rdr = csv::Reader::from_reader(SPEAKER_PARTIES_CSV.as_bytes());
    let headers = rdr.headers()?.clone();
    let (id_col, group_col) = (
        headers.iter().position(|h| h == "speaker_id").context("speaker_parties.csv: no speaker_id")?,
        headers.iter().position(|h| h == "party_group").context("speaker_parties.csv: no party_group")?,
    );
    {
        let mut ins = conn.prepare("INSERT OR REPLACE INTO speaker_party VALUES (?1, ?2)")?;
        for rec in rdr.records() {
            let rec = rec?;
            if let (Some(id), Some(group)) = (opt(&rec[id_col]), opt(&rec[group_col])) {
                ins.execute(params![id, group])?;
            }
        }
    }
    conn.execute_batch(
        r#"
        UPDATE speech SET party_inferred = 1, party = COALESCE(
            (SELECT sp.party FROM speaker_party sp WHERE sp.speaker_id = speech.speaker_id),
            (SELECT s2.fraktion FROM speech s2
              WHERE s2.speaker_id = speech.speaker_id AND s2.wahlperiode = speech.wahlperiode
                AND s2.fraktion IS NOT NULL
              GROUP BY s2.fraktion ORDER BY COUNT(*) DESC LIMIT 1),
            (SELECT mf.fraktion FROM mdb_fraktion mf
              WHERE mf.id = speech.speaker_id AND mf.wahlperiode = speech.wahlperiode
                AND mf.fraktion <> 'fraktionslos'
              ORDER BY mf.seq LIMIT 1),

            (SELECT s2.fraktion FROM speech s2
              WHERE s2.speaker_id = speech.speaker_id AND s2.fraktion IS NOT NULL
              GROUP BY s2.fraktion ORDER BY COUNT(*) DESC LIMIT 1),
            CASE role_kind WHEN 'bundesrat' THEN 'Bundesrat'
                           WHEN 'regierung' THEN 'Regierung (ohne Fraktion)'
                           WHEN 'chair' THEN 'Präsidium'
                           ELSE 'sonstige' END)
        WHERE fraktion IS NULL;
        "#,
    )?;
    // Old-format text speeches have no speaker ids: fall back to the same speaker *name* —
    // same WP first, then any WP (ministers who also spoke as MPs). Names are normalized by
    // dropping academic titles.
    conn.execute_batch(
        r#"
        CREATE TEMP TABLE IF NOT EXISTS name_party AS SELECT '' AS wp, '' AS name, '' AS party LIMIT 0;
        DELETE FROM name_party;
        INSERT INTO name_party
          SELECT wahlperiode, name, fraktion FROM (
            SELECT wahlperiode, TRIM(REPLACE(REPLACE(REPLACE(speaker_name, 'Dr. ', ''), 'Prof. ', ''), 'h. c. ', '')) AS name,
                   fraktion, COUNT(*) AS n,
                   ROW_NUMBER() OVER (PARTITION BY wahlperiode, TRIM(REPLACE(REPLACE(REPLACE(speaker_name, 'Dr. ', ''), 'Prof. ', ''), 'h. c. ', ''))
                                      ORDER BY COUNT(*) DESC) AS rk
            FROM speech WHERE fraktion IS NOT NULL AND speaker_name IS NOT NULL
            GROUP BY 1, 2, 3)
          WHERE rk = 1;
        CREATE INDEX IF NOT EXISTS temp.name_party_idx ON name_party(name, wp);
        UPDATE speech SET party = COALESCE(
            (SELECT np.party FROM name_party np
              WHERE np.name = TRIM(REPLACE(REPLACE(REPLACE(speech.speaker_name, 'Dr. ', ''), 'Prof. ', ''), 'h. c. ', ''))
                AND np.wp = speech.wahlperiode),
            (SELECT np.party FROM name_party np
              WHERE np.name = TRIM(REPLACE(REPLACE(REPLACE(speech.speaker_name, 'Dr. ', ''), 'Prof. ', ''), 'h. c. ', ''))
                AND ABS(np.wp - speech.wahlperiode) = 1
              ORDER BY np.wp DESC LIMIT 1),
            party)
        WHERE fraktion IS NULL AND speaker_id IS NULL AND speaker_name IS NOT NULL
          AND party IN ('Regierung (ohne Fraktion)', 'sonstige', 'Bundesrat');
        UPDATE speech SET party = 'CDU/CSU', fraktion = 'CDU/CSU' WHERE fraktion IN ('CDU', 'CSU');
        CREATE TEMP TABLE IF NOT EXISTS name_override (name TEXT, wp_from INT, wp_to INT, party TEXT);
        UPDATE speech SET party = 'CDU/CSU' WHERE party IN ('CDU', 'CSU');
        -- WP 12: the Gruppe was called 'Bündnis 90/Die Grünen'; heads use both spellings.
        -- (WP 11 'BÜNDNIS 90/GRÜNE' = the east German Volkskammer delegates, kept separate.)
        UPDATE speech SET party = 'BÜNDNIS 90/DIE GRÜNEN'
         WHERE wahlperiode = 12 AND party = 'BÜNDNIS 90/GRÜNE';
        UPDATE speech SET party = 'PDS/Linke Liste' WHERE wahlperiode = 12 AND party = 'PDS';
        "#,
    )?;
    apply_name_overrides(conn)?;
    Ok(())
}

/// Print speeches per WP × party, and a few data-quality counts.
pub fn print_summary(conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT party, wahlperiode, COUNT(*), SUM(party_inferred) FROM speech
         GROUP BY party, wahlperiode ORDER BY party, wahlperiode",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, u16>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })?;
    let mut table: std::collections::BTreeMap<String, [(i64, i64); 4]> = Default::default();
    for row in rows {
        let (party, wp, n, inf) = row?;
        if (18..=21).contains(&wp) {
            table.entry(party).or_default()[(wp - 18) as usize] = (n, inf);
        }
    }
    println!(
        "{:<28} {:>14} {:>14} {:>14} {:>14}",
        "party (inferred)", "WP18", "WP19", "WP20", "WP21"
    );
    for (party, cells) in &table {
        print!("{party:<28}");
        for (n, inf) in cells {
            print!(" {:>14}", format!("{n} ({inf})"));
        }
        println!();
    }
    let q = |sql: &str| -> Result<i64> { Ok(conn.query_row(sql, [], |r| r.get(0))?) };
    println!(
        "\nspeeches: {}  comments: {}  quotes: {}",
        q("SELECT COUNT(*) FROM speech")?,
        q("SELECT COUNT(*) FROM comment")?,
        q("SELECT COUNT(*) FROM quote")?
    );
    println!(
        "chair_suspect: {}  empty text: {}  role speeches: {}  of which bundesrat: {}  other: {}",
        q("SELECT COUNT(*) FROM speech WHERE chair_suspect")?,
        q("SELECT COUNT(*) FROM speech WHERE text = ''")?,
        q("SELECT COUNT(*) FROM speech WHERE role IS NOT NULL")?,
        q("SELECT COUNT(*) FROM speech WHERE role_kind = 'bundesrat'")?,
        q("SELECT COUNT(*) FROM speech WHERE role_kind = 'other'")?,
    );
    println!(
        "chair-role speeches: {}  still without party group: {}",
        q("SELECT COUNT(*) FROM speech WHERE role_kind = 'chair'")?,
        q("SELECT COUNT(*) FROM speech WHERE party IN ('Regierung (ohne Fraktion)', 'sonstige')")?,
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(r: &str) -> &'static str {
        role_kind(&normalize_role(r))
    }

    #[test]
    fn normalizes_roles() {
        assert_eq!(
            normalize_role("B undesministerin für Bildung und Forschung"),
            "Bundesministerin für Bildung und Forschung"
        );
        assert_eq!(normalize_role("Parl. Staats\u{ad}sekretärin BMUB"), "Parl. Staatssekretärin BMUB");
        assert_eq!(
            normalize_role("Minister\n                                    (Sachsen-Anhalt)"),
            "Minister (Sachsen-Anhalt)"
        );
    }

    #[test]
    fn classifies_roles() {
        for r in [
            "Bundeskanzlerin",
            "Bundesminister der Finanzen",
            "Parl. Staatssekretärin BMUB",
            "Staatsminister im Auswärtigen Amt",
            "Staatsministerin bei der Bundeskanzlerin",
            "Beauftragter der Bundesregierung für Ostdeutschland",
            "Drogenbeauftragte der Bundesregierung",
            "Koordinatorin der Bundesregierung für die Deutsche Luft- und Raumfahrt",
        ] {
            assert_eq!(kind(r), "regierung", "{r}");
        }
        for r in [
            "Minister (Nordrhein-Westfalen)",
            "Ministerpräsidentin (Saarland)",
            "Senatorin (Berlin)",
            "Senator",
            "Erster Bürgermeister (Hamburg)",
            "Bürgermeister von Bremen",
            "Minister",
            "Staatsminister",
            "Präsidentin des Bundesrates",
        ] {
            assert_eq!(kind(r), "bundesrat", "{r}");
        }
        for r in ["Präsident", "Vizepräsidentin", "Alterspräsident", "Präsident Dr. Norbert Lammert"] {
            assert_eq!(kind(r), "chair", "{r}");
        }
        for r in [
            "Wehrbeauftragte des Deutschen Bundestages",
            "Polizeibeauftragter des Bundes beim Deutschen Bundestag",
            "Bundespräsident a. D.",
            "Präsident der Assemblée nationale",
        ] {
            assert_eq!(kind(r), "other", "{r}");
        }
    }

    #[test]
    fn na_is_none() {
        assert_eq!(opt("NA"), None);
        assert_eq!(opt("  "), None);
        assert_eq!(opt("SPD"), Some("SPD"));
    }

    #[test]
    fn speaker_parties_csv_is_valid() {
        let mut rdr = csv::Reader::from_reader(SPEAKER_PARTIES_CSV.as_bytes());
        let allowed = [
            "CDU/CSU", "SPD", "BÜNDNIS 90/DIE GRÜNEN", "FDP", "DIE LINKE", "AfD", "parteilos",
        ];
        let h = rdr.headers().unwrap().clone();
        let g = h.iter().position(|c| c == "party_group").unwrap();
        for rec in rdr.records() {
            let rec = rec.unwrap();
            if let Some(v) = opt(&rec[g]) {
                assert!(allowed.contains(&v), "unexpected party_group {v:?}");
            }
        }
    }
}
