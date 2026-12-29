use anyhow::Result;
use exif::{In, Reader, Tag, Value};
use std::fs::File;
use std::io::{BufRead, BufReader, Cursor, Seek};
use std::path::Path;

use crate::models::ExifData;

pub struct ExifParser;

impl ExifParser {
    pub fn parse<P: AsRef<Path>>(path: P) -> Result<ExifData> {
        let file = File::open(&path)?;
        let mut bufreader = BufReader::new(file);
        Self::parse_reader(&mut bufreader)
    }

    /// Parse EXIF metadata from a buffer that has already been read from disk.
    pub fn parse_bytes(bytes: &[u8]) -> Result<ExifData> {
        let mut cursor = Cursor::new(bytes);
        Self::parse_reader(&mut cursor)
    }

    fn parse_reader<R: BufRead + Seek>(reader: &mut R) -> Result<ExifData> {
        let exifreader = Reader::new();

        let exif = match exifreader.read_from_container(reader) {
            Ok(exif) => exif,
            Err(_) => return Ok(ExifData::default()),
        };

        let mut data = ExifData::default();

        if let Some(field) = exif.get_field(Tag::Make, In::PRIMARY) {
            data.camera_make = Some(
                field
                    .display_value()
                    .to_string()
                    .replace('"', "")
                    .trim()
                    .to_string(),
            );
        }
        if let Some(field) = exif.get_field(Tag::Model, In::PRIMARY) {
            data.camera_model = Some(
                field
                    .display_value()
                    .to_string()
                    .replace('"', "")
                    .trim()
                    .to_string(),
            );
        }
        if let Some(field) = exif.get_field(Tag::LensModel, In::PRIMARY) {
            data.lens_model = Some(
                field
                    .display_value()
                    .to_string()
                    .replace('"', "")
                    .trim()
                    .to_string(),
            );
        }
        if let Some(field) = exif.get_field(Tag::FNumber, In::PRIMARY) {
            data.f_number = Some(format!("f/{}", field.display_value()));
        }
        if let Some(field) = exif.get_field(Tag::ExposureTime, In::PRIMARY) {
            data.exposure_time = Some(format!("{}s", field.display_value()));
        }
        if let Some(field) = exif.get_field(Tag::PhotographicSensitivity, In::PRIMARY) {
            if let Value::Short(ref v) = field.value {
                if let Some(&iso) = v.first() {
                    data.iso = Some(iso as u32);
                }
            }
        }
        if let Some(field) = exif.get_field(Tag::FocalLength, In::PRIMARY) {
            data.focal_length = Some(format!("{}mm", field.display_value()));
        }
        if let Some(field) = exif.get_field(Tag::DateTimeOriginal, In::PRIMARY) {
            data.date_time_original = Some(
                field
                    .display_value()
                    .to_string()
                    .replace('"', "")
                    .trim()
                    .to_string(),
            );
        }
        if let Some(field) = exif.get_field(Tag::Orientation, In::PRIMARY) {
            if let Value::Short(ref v) = field.value {
                if let Some(&orientation) = v.first() {
                    data.orientation = Some(orientation as u32);
                }
            }
        }

        Ok(data)
    }
}
