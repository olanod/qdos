/// A single stage in a pipeline: skill name + arguments.
#[derive(Debug, Clone, PartialEq)]
pub struct Stage {
    pub skill: String,
    pub args: Vec<String>,
}

/// Parse a nushell-style pipeline into stages.
///
/// Supports:
/// - Pipe operator: `cmd1 arg | cmd2 arg`
/// - Quoted strings: `cmd "hello world"` or `cmd 'hello world'`
/// - Escape within double quotes: `cmd "say \"hi\""`
///
/// Does NOT support (yet): subexpressions, variables, redirects, closures.
pub fn parse(script: &str) -> Result<Vec<Stage>, ParseError> {
    let segments = split_pipes(script)?;
    let mut stages = Vec::with_capacity(segments.len());

    for (i, segment) in segments.iter().enumerate() {
        let tokens = tokenize(segment)?;
        if tokens.is_empty() {
            if i == 0 {
                return Err(ParseError::EmptyPipeline);
            }
            return Err(ParseError::EmptyStage(i));
        }
        stages.push(Stage {
            skill: tokens[0].clone(),
            args: tokens[1..].to_vec(),
        });
    }

    if stages.is_empty() {
        return Err(ParseError::EmptyPipeline);
    }

    Ok(stages)
}

#[derive(Debug, Clone, PartialEq)]
pub enum ParseError {
    EmptyPipeline,
    EmptyStage(usize),
    UnterminatedQuote,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ParseError::EmptyPipeline => write!(f, "empty pipeline"),
            ParseError::EmptyStage(i) => write!(f, "empty stage at position {i}"),
            ParseError::UnterminatedQuote => write!(f, "unterminated quote"),
        }
    }
}

/// Split on unquoted `|` characters.
fn split_pipes(input: &str) -> Result<Vec<&str>, ParseError> {
    let mut segments = Vec::new();
    let mut start = 0;
    let mut in_single = false;
    let mut in_double = false;
    let mut prev_escape = false;
    let bytes = input.as_bytes();

    for i in 0..bytes.len() {
        let ch = bytes[i];

        if prev_escape {
            prev_escape = false;
            continue;
        }

        match ch {
            b'\\' if in_double => {
                prev_escape = true;
            }
            b'\'' if !in_double => {
                in_single = !in_single;
            }
            b'"' if !in_single => {
                in_double = !in_double;
            }
            b'|' if !in_single && !in_double => {
                segments.push(&input[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }

    if in_single || in_double {
        return Err(ParseError::UnterminatedQuote);
    }

    segments.push(&input[start..]);
    Ok(segments)
}

/// Tokenize a single pipeline segment into words, handling quotes.
fn tokenize(input: &str) -> Result<Vec<String>, ParseError> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut prev_escape = false;

    for ch in input.chars() {
        if prev_escape {
            current.push(ch);
            prev_escape = false;
            continue;
        }

        match ch {
            '\\' if in_double => {
                prev_escape = true;
            }
            '\'' if !in_double => {
                in_single = !in_single;
                // Don't push the quote itself
            }
            '"' if !in_single => {
                in_double = !in_double;
            }
            ' ' | '\t' if !in_single && !in_double => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            _ => {
                current.push(ch);
            }
        }
    }

    if in_single || in_double {
        return Err(ParseError::UnterminatedQuote);
    }

    if !current.is_empty() {
        tokens.push(current);
    }

    Ok(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_command() {
        let stages = parse("weather_in Berlin").unwrap();
        assert_eq!(stages.len(), 1);
        assert_eq!(stages[0].skill, "weather_in");
        assert_eq!(stages[0].args, vec!["Berlin"]);
    }

    #[test]
    fn pipeline() {
        let stages = parse("weather_in Berlin | msg bob").unwrap();
        assert_eq!(stages.len(), 2);
        assert_eq!(stages[0].skill, "weather_in");
        assert_eq!(stages[0].args, vec!["Berlin"]);
        assert_eq!(stages[1].skill, "msg");
        assert_eq!(stages[1].args, vec!["bob"]);
    }

    #[test]
    fn three_stages() {
        let stages = parse("fetch url | transform | store results").unwrap();
        assert_eq!(stages.len(), 3);
        assert_eq!(stages[2].skill, "store");
        assert_eq!(stages[2].args, vec!["results"]);
    }

    #[test]
    fn quoted_args() {
        let stages = parse(r#"weather_in "New York" | msg bob"#).unwrap();
        assert_eq!(stages[0].args, vec!["New York"]);
    }

    #[test]
    fn single_quoted() {
        let stages = parse("echo 'hello world'").unwrap();
        assert_eq!(stages[0].args, vec!["hello world"]);
    }

    #[test]
    fn pipe_in_quotes() {
        let stages = parse(r#"echo "a | b""#).unwrap();
        assert_eq!(stages.len(), 1);
        assert_eq!(stages[0].args, vec!["a | b"]);
    }

    #[test]
    fn empty_pipeline_err() {
        assert_eq!(parse("").unwrap_err(), ParseError::EmptyPipeline);
        assert_eq!(parse("   ").unwrap_err(), ParseError::EmptyPipeline);
    }

    #[test]
    fn empty_stage_err() {
        assert_eq!(parse("echo hi |").unwrap_err(), ParseError::EmptyStage(1));
    }

    #[test]
    fn unterminated_quote_err() {
        assert_eq!(
            parse(r#"echo "hello"#).unwrap_err(),
            ParseError::UnterminatedQuote
        );
    }

    #[test]
    fn no_args() {
        let stages = parse("status").unwrap();
        assert_eq!(stages[0].skill, "status");
        assert!(stages[0].args.is_empty());
    }

    #[test]
    fn escaped_quote_in_double() {
        let stages = parse(r#"echo "say \"hi\"""#).unwrap();
        assert_eq!(stages[0].args, vec![r#"say "hi""#]);
    }
}
