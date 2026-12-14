use super::{contract::ManagedField, writer::ProjectedField};
use crate::{
    domain::{CommandError, ErrorCode, ToolManagedValue},
    platform::filesystem::sha256_bytes,
};
use std::collections::{HashMap, HashSet};
use zeroize::Zeroizing;

// 仅解析原生 dotenv 的保守单行子集；不通过 shell 求值，也不猜测不支持的语法。
struct Assignment<'a> {
    key: &'a str,
    value: Zeroizing<String>,
    line_start: usize,
    line_end: usize,
    value_start: usize,
    value_end: usize,
    comment_start: Option<usize>,
}

struct Document<'a> {
    source: &'a str,
    assignment_list: Vec<Assignment<'a>>,
}

fn parse_error() -> CommandError {
    CommandError::new(
        ErrorCode::UnsupportedFormat,
        "dotenv 配置超出已支持的单行语法范围",
    )
}

fn is_valid_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
}

fn field_key(path: &[String]) -> Result<&str, CommandError> {
    if path.len() != 1 || !is_valid_key(&path[0]) {
        return Err(CommandError::invalid("dotenv 受管字段必须是单层环境变量名"));
    }
    Ok(&path[0])
}

impl<'a> Document<'a> {
    fn parse(bytes: &'a [u8]) -> Result<Self, CommandError> {
        let source = std::str::from_utf8(bytes)
            .map_err(|_| CommandError::new(ErrorCode::ParseFailed, "dotenv 不是有效 UTF-8"))?;
        if source
            .chars()
            .any(|character| character.is_control() && !['\n', '\r', '\t'].contains(&character))
        {
            return Err(parse_error());
        }
        let mut assignment_list = Vec::new();
        let mut key_set = HashSet::new();
        let mut offset = if source.starts_with('\u{feff}') { 3 } else { 0 };
        for raw_line in source[offset..].split_inclusive('\n') {
            let line = raw_line.strip_suffix('\n').unwrap_or(raw_line);
            let line = if raw_line.ends_with('\n') {
                line.strip_suffix('\r').unwrap_or(line)
            } else {
                line
            };
            if line.contains('\r') {
                return Err(parse_error());
            }
            let mut content = line.trim_start_matches([' ', '\t']);
            if content.is_empty() || content.starts_with('#') {
                offset += raw_line.len();
                continue;
            }
            if content.starts_with("export ") || content.starts_with("export\t") {
                content = content[6..].trim_start_matches([' ', '\t']);
            }
            let (raw_key, raw_value) = content.split_once('=').ok_or_else(parse_error)?;
            let key = raw_key.trim_end_matches([' ', '\t']);
            if !is_valid_key(key) || !key_set.insert(key.to_ascii_lowercase()) {
                return Err(parse_error());
            }
            let value_text = raw_value.trim_start();
            let value_start = offset + line.len() - value_text.len();
            let (value, value_length, tail) =
                if let Some(quote @ ('\'' | '"' | '`')) = value_text.chars().next() {
                    let mut character_iter = value_text[1..].char_indices();
                    let mut closing_index = None;
                    while let Some((index, character)) = character_iter.next() {
                        if character == '\\'
                            && character_iter
                                .clone()
                                .next()
                                .is_some_and(|(_, next)| next == quote)
                        {
                            character_iter.next();
                        } else if character == quote {
                            closing_index = Some(index + 1);
                            break;
                        }
                    }
                    let closing_index = closing_index.ok_or_else(parse_error)?;
                    let raw_value = &value_text[1..closing_index];
                    let value = if quote == '"' {
                        let expanded_newline = Zeroizing::new(raw_value.replace("\\n", "\n"));
                        Zeroizing::new(expanded_newline.replace("\\r", "\r"))
                    } else {
                        Zeroizing::new(raw_value.to_owned())
                    };
                    let tail = &value_text[closing_index + 1..];
                    if !tail.trim_start_matches([' ', '\t']).is_empty()
                        && !tail.trim_start_matches([' ', '\t']).starts_with('#')
                    {
                        return Err(parse_error());
                    }
                    (value, closing_index + 1, tail)
                } else {
                    let end = value_text.find('#').unwrap_or(value_text.len());
                    let raw_value = value_text[..end].trim_end();
                    (
                        Zeroizing::new(raw_value.to_owned()),
                        raw_value.len(),
                        &value_text[raw_value.len()..],
                    )
                };
            assignment_list.push(Assignment {
                key,
                value,
                line_start: offset,
                line_end: offset + raw_line.len(),
                value_start,
                value_end: value_start + value_length,
                comment_start: tail
                    .find('#')
                    .map(|index| value_start + value_length + index),
            });
            offset += raw_line.len();
        }
        Ok(Self {
            source,
            assignment_list,
        })
    }

    fn get(&self, key: &str) -> Option<&str> {
        self.assignment_list
            .iter()
            .find(|assignment| assignment.key == key)
            .map(|assignment| assignment.value.as_str())
    }
}

pub(super) fn read_fields(
    bytes: &[u8],
    field_list: &[ManagedField],
) -> Result<Vec<ToolManagedValue>, CommandError> {
    let document = Document::parse(bytes)?;
    field_list
        .iter()
        .map(|field| {
            let value = document.get(field_key(&field.key_path)?);
            let redacted = field.value_type == "secret";
            Ok(ToolManagedValue {
                key_path: field.key_path.clone(),
                value: value
                    .map(|value| {
                        if redacted {
                            Ok("<secret>".into())
                        } else {
                            serde_json::to_string(value)
                                .map_err(|_| CommandError::internal("dotenv 字段无法编码"))
                        }
                    })
                    .transpose()?,
                present: value.is_some(),
                redacted,
            })
        })
        .collect()
}

pub(super) fn fingerprints(
    bytes: &[u8],
    field_list: &[ManagedField],
) -> Result<Vec<String>, CommandError> {
    let document = Document::parse(bytes)?;
    field_list
        .iter()
        .map(|field| {
            let value = document.get(field_key(&field.key_path)?);
            let encoded = Zeroizing::new(
                serde_json::to_vec(&(value.is_some(), value))
                    .map_err(|_| CommandError::internal("dotenv 指纹无法编码"))?,
            );
            Ok(sha256_bytes(&encoded))
        })
        .collect()
}

fn encode_value(value: &str) -> Result<Zeroizing<String>, CommandError> {
    if value.chars().any(char::is_control) {
        return Err(CommandError::invalid("dotenv 目标值不能包含控制字符"));
    }
    for quote in ['\'', '`', '"'] {
        // dotenv 不解除引号转义，双引号还会展开反斜线 n/r；不能使用 JSON/shell 转义。
        if !value.contains(quote)
            && !(quote == '"' && (value.contains("\\n") || value.contains("\\r")))
            && !value.ends_with('\\')
        {
            return Ok(Zeroizing::new(format!("{quote}{value}{quote}")));
        }
    }
    if !value.starts_with(['\'', '"', '`']) && value.trim() == value && !value.contains('#') {
        return Ok(Zeroizing::new(value.to_owned()));
    }
    Err(CommandError::invalid("dotenv 目标值无法用原生格式无损表示"))
}

pub(super) fn merge(
    bytes: &[u8],
    field_list: &[ProjectedField<'_>],
) -> Result<Vec<u8>, CommandError> {
    let document = Document::parse(bytes)?;
    let mut patch_map = HashMap::new();
    let mut patch_key_set = HashSet::new();
    for field in field_list {
        let key = field_key(field.key_path)?;
        if !patch_key_set.insert(key.to_ascii_lowercase()) {
            return Err(CommandError::invalid("dotenv 投影字段重复"));
        }
        if document
            .assignment_list
            .iter()
            .any(|assignment| assignment.key != key && assignment.key.eq_ignore_ascii_case(key))
        {
            return Err(CommandError::conflict(
                "dotenv 字段大小写存在歧义，请重新加载",
            ));
        }
        patch_map.insert(key, field.value);
    }
    let mut output = Zeroizing::new(String::with_capacity(bytes.len()));
    let mut cursor = 0;
    for assignment in &document.assignment_list {
        let Some(value) = patch_map.remove(assignment.key) else {
            continue;
        };
        match value {
            Some(value) if value == assignment.value.as_str() => continue,
            Some(value) => {
                let encoded = encode_value(value)?;
                output.push_str(&document.source[cursor..assignment.value_start]);
                output.push_str(&encoded);
                cursor = assignment.value_end;
            }
            None => {
                output.push_str(&document.source[cursor..assignment.line_start]);
                if let Some(comment_start) = assignment.comment_start {
                    let line = &document.source[assignment.line_start..assignment.line_end];
                    let indent_length = line.len() - line.trim_start_matches([' ', '\t']).len();
                    output.push_str(&line[..indent_length]);
                    output.push_str(&document.source[comment_start..assignment.line_end]);
                }
                cursor = assignment.line_end;
            }
        }
    }
    output.push_str(&document.source[cursor..]);
    let newline = if document.source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    // 按契约投影顺序追加，不能依赖 HashMap 的不稳定迭代顺序。
    for field in field_list {
        let key = field_key(field.key_path)?;
        if let Some(Some(value)) = patch_map.remove(key) {
            let encoded = encode_value(value)?;
            if !output.is_empty() && output.as_str() != "\u{feff}" && !output.ends_with('\n') {
                output.push_str(newline);
            }
            output.push_str(key);
            output.push('=');
            output.push_str(&encoded);
            output.push_str(newline);
        }
    }
    Ok(output.as_bytes().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{
        contract::ToolContract,
        reader,
        writer::{self, ConfigFieldPatch},
    };

    fn contract() -> ToolContract {
        ToolContract::parse(include_str!("../../contracts/tools/gemini_cli.toml")).unwrap()
    }

    fn model_patch(value: Option<&str>) -> ConfigFieldPatch {
        ConfigFieldPatch {
            key_path: vec!["GEMINI_MODEL".into()],
            value: value.map(str::to_owned),
        }
    }

    #[test]
    fn dotenv_reader_redacts_secret_and_does_not_return_unknown_fields() {
        let contract = contract();
        let view = reader::read_fields(
            "dotenv",
            include_bytes!("../../tests/fixtures/gemini/0.64.0/user.env"),
            &contract.managed_fields,
        )
        .unwrap();
        assert_eq!(view.len(), 3);
        assert_eq!(view[0].value.as_deref(), Some("\"https://before.invalid\""));
        assert_eq!(view[2].value.as_deref(), Some("<secret>"));
        assert!(view[2].redacted && view[2].present);
        let encoded = serde_json::to_string(&view).unwrap();
        assert!(!encoded.contains("agent-dock-fixture-old-key"));
        assert!(!encoded.contains("USER_CUSTOM_SETTING"));
        assert!(!reader::has_writable_fields(&contract));
    }

    #[test]
    fn dotenv_merge_preserves_bom_crlf_export_spacing_and_all_comments() {
        let source = "\u{feff}# 原始\r\nexport GEMINI_MODEL \t=  \"old\"  # 模型\r\nCUSTOM='keep # exact'\r\n\r\n";
        let merged = writer::merge_managed_fields(
            &contract(),
            source.as_bytes(),
            &[model_patch(Some("new#model"))],
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(merged).unwrap(),
            source.replace("\"old\"", "'new#model'")
        );
    }

    #[test]
    fn dotenv_same_value_keeps_original_representation_and_is_idempotent() {
        for source in [
            "export GEMINI_MODEL = `same` # keep",
            "GEMINI_MODEL=\"same\"\r\n",
            "GEMINI_MODEL=same",
            "\u{feff}GEMINI_MODEL='same'\n",
        ] {
            let patch_list = [model_patch(Some("same"))];
            let first =
                writer::merge_managed_fields(&contract(), source.as_bytes(), &patch_list).unwrap();
            assert_eq!(first, source.as_bytes());
            assert_eq!(
                writer::merge_managed_fields(&contract(), &first, &patch_list).unwrap(),
                first
            );
        }
    }

    #[test]
    fn dotenv_delete_retains_inline_comment_bom_and_unmanaged_lines() {
        let source = "\u{feff}  export GEMINI_MODEL='old' # 模型备注\r\nOTHER=x\n";
        let merged =
            writer::merge_managed_fields(&contract(), source.as_bytes(), &[model_patch(None)])
                .unwrap();
        assert_eq!(merged, "\u{feff}  # 模型备注\r\nOTHER=x\n".as_bytes());
        assert_eq!(
            writer::merge_managed_fields(&contract(), &merged, &[model_patch(None)]).unwrap(),
            merged
        );
        assert_eq!(
            writer::merge_managed_fields(&contract(), b"GEMINI_MODEL=x", &[model_patch(None)])
                .unwrap(),
            b""
        );
    }

    #[test]
    fn dotenv_append_preserves_existing_line_endings_and_uses_stable_projection_order() {
        let patch_list = [
            model_patch(Some("new")),
            ConfigFieldPatch {
                key_path: vec!["GOOGLE_GEMINI_BASE_URL".into()],
                value: Some("https://new.invalid".into()),
            },
        ];
        for source in ["", "\u{feff}", "# no newline", "# crlf\r\nOTHER=x"] {
            let newline = if source.contains("\r\n") {
                "\r\n"
            } else {
                "\n"
            };
            let separator = if source.is_empty() || source == "\u{feff}" {
                ""
            } else {
                newline
            };
            let expected = format!(
                "{source}{separator}GEMINI_MODEL='new'{newline}GOOGLE_GEMINI_BASE_URL='https://new.invalid'{newline}"
            );
            let merged =
                writer::merge_managed_fields(&contract(), source.as_bytes(), &patch_list).unwrap();
            assert_eq!(merged, expected.as_bytes());
            assert_eq!(
                writer::merge_managed_fields(&contract(), &merged, &patch_list).unwrap(),
                merged
            );
        }
    }

    #[test]
    fn dotenv_fingerprints_compare_semantics_and_distinguish_empty_missing_and_changed_secret() {
        let contract = contract();
        let fingerprint = |source: &[u8]| {
            reader::read_field_fingerprints("dotenv", source, &contract.managed_fields).unwrap()
        };
        assert_eq!(
            fingerprint(b"GEMINI_API_KEY='one'\n"),
            fingerprint(b"export GEMINI_API_KEY = \"one\" # same\r\n")
        );
        assert_ne!(
            fingerprint(b"GEMINI_API_KEY=one\n"),
            fingerprint(b"GEMINI_API_KEY=two\n")
        );
        assert_ne!(
            fingerprint(b"GEMINI_API_KEY=\n"),
            fingerprint(b"# absent\n")
        );
        let field_list =
            reader::read_fields("dotenv", b"GEMINI_API_KEY=\n", &contract.managed_fields).unwrap();
        assert!(field_list[2].present);
        assert_eq!(field_list[2].value.as_deref(), Some("<secret>"));
    }

    #[test]
    fn dotenv_unsupported_syntax_and_duplicate_keys_fail_without_disclosing_source() {
        for source in [
            "GEMINI_MODEL='private\nvalue'",
            "GEMINI_MODEL=\"private",
            "GEMINI_MODEL=x\nGEMINI_MODEL=private",
            "GEMINI_MODEL=x\ngemini_model=private",
            "source private",
            "GEMINI_MODEL: private",
            "GEMINI_MODEL=\"private\" extra",
            "X=private\rY=x",
            "X=private\0",
            "X=private\r",
        ] {
            let read_error =
                reader::read_fields("dotenv", source.as_bytes(), &contract().managed_fields)
                    .unwrap_err();
            assert!(matches!(read_error.code, ErrorCode::UnsupportedFormat));
            assert!(!read_error.message.contains("private"));
            assert!(
                writer::merge_managed_fields(
                    &contract(),
                    source.as_bytes(),
                    &[model_patch(Some("new"))]
                )
                .is_err()
            );
        }
        assert!(reader::read_fields("dotenv", &[0xff], &contract().managed_fields).is_err());
    }

    #[test]
    fn dotenv_projected_strings_roundtrip_without_shell_or_json_expansion() {
        for value in [
            "",
            "a # b",
            "a'b",
            "a'b`c",
            "${SECRET} $(whoami)",
            "C:\\new\\root",
            "ends\\",
            "中文模型",
            "a'b`c\"d",
        ] {
            let merged =
                writer::merge_managed_fields(&contract(), b"", &[model_patch(Some(value))])
                    .unwrap();
            let document = Document::parse(&merged).unwrap();
            assert_eq!(document.get("GEMINI_MODEL"), Some(value));
        }
        for value in ["a'b`c\"d#e", "#ends\\", "newline\nvalue"] {
            assert!(
                writer::merge_managed_fields(&contract(), b"", &[model_patch(Some(value))])
                    .is_err()
            );
        }
        let document =
            Document::parse(b"A=\"line\\nnext\\r\"\nB='line\\nnext'\nC=`quoted # value`\n")
                .unwrap();
        assert_eq!(document.get("A"), Some("line\nnext\r"));
        assert_eq!(document.get("B"), Some("line\\nnext"));
        assert_eq!(document.get("C"), Some("quoted # value"));
        let document =
            Document::parse("A=\u{a0}value\u{a0} # comment\nB=' value '\n".as_bytes()).unwrap();
        assert_eq!(document.get("A"), Some("value"));
        assert_eq!(document.get("B"), Some(" value "));
    }

    #[test]
    fn dotenv_secret_generic_patches_and_nested_paths_are_rejected() {
        let contract = contract();
        assert!(matches!(
            writer::merge_managed_fields(
                &contract,
                b"",
                &[ConfigFieldPatch {
                    key_path: vec!["GEMINI_API_KEY".into()],
                    value: Some("private".into())
                }]
            )
            .unwrap_err()
            .code,
            ErrorCode::UnsupportedVersion
        ));
        for path in [
            vec![],
            vec!["parent".into(), "child".into()],
            vec!["bad key".into()],
        ] {
            assert!(
                merge(
                    b"",
                    &[ProjectedField {
                        key_path: &path,
                        value: Some("private")
                    }]
                )
                .is_err()
            );
        }
        assert!(
            writer::merge_managed_fields(
                &contract,
                b"gemini_model=old",
                &[model_patch(Some("new"))]
            )
            .is_err()
        );
        let path = vec!["GEMINI_MODEL".into()];
        assert!(
            merge(
                b"",
                &[
                    ProjectedField {
                        key_path: &path,
                        value: Some("one")
                    },
                    ProjectedField {
                        key_path: &path,
                        value: Some("two")
                    }
                ]
            )
            .is_err()
        );
    }
}
