const QUOTE: char = '"';

enum State {
    StartRecord,
    StartField,
    InField,
    InQuoted,
    QuoteInQuoted,
}

struct Reader {
    delimiter: char,
    state: State,
    field: String,
    record: Vec<String>,
    records: Vec<Vec<String>>,
    after_carriage_return: bool,
}

impl Reader {
    fn save_field(&mut self) {
        self.record.push(std::mem::take(&mut self.field));
    }

    fn end_record(&mut self, character: char) {
        self.records.push(std::mem::take(&mut self.record));
        self.state = State::StartRecord;
        self.after_carriage_return = character == '\r';
    }

    fn feed(&mut self, character: char) {
        let line_end = character == '\n' || character == '\r';
        if std::mem::take(&mut self.after_carriage_return)
            && character == '\n'
            && matches!(self.state, State::StartRecord)
        {
            return;
        }
        match self.state {
            State::StartRecord if line_end => self.end_record(character),
            State::StartRecord | State::StartField => {
                if line_end {
                    self.save_field();
                    self.end_record(character);
                } else if character == QUOTE {
                    self.state = State::InQuoted;
                } else if character == self.delimiter {
                    self.save_field();
                    self.state = State::StartField;
                } else {
                    self.field.push(character);
                    self.state = State::InField;
                }
            }
            State::InField => {
                if line_end {
                    self.save_field();
                    self.end_record(character);
                } else if character == self.delimiter {
                    self.save_field();
                    self.state = State::StartField;
                } else {
                    self.field.push(character);
                }
            }
            State::InQuoted => {
                if character == QUOTE {
                    self.state = State::QuoteInQuoted;
                } else {
                    self.field.push(character);
                }
            }
            State::QuoteInQuoted => {
                if character == QUOTE {
                    self.field.push(character);
                    self.state = State::InQuoted;
                } else if character == self.delimiter {
                    self.save_field();
                    self.state = State::StartField;
                } else if line_end {
                    self.save_field();
                    self.end_record(character);
                } else {
                    self.field.push(character);
                    self.state = State::InField;
                }
            }
        }
    }

    fn finish(mut self) -> Vec<Vec<String>> {
        match self.state {
            State::StartRecord => {}
            State::StartField | State::InField | State::InQuoted | State::QuoteInQuoted => {
                self.save_field();
                self.records.push(std::mem::take(&mut self.record));
            }
        }
        self.records
    }
}

pub fn rows(text: &str, delimiter: char) -> Vec<Vec<String>> {
    let mut reader = Reader {
        delimiter,
        state: State::StartRecord,
        field: String::new(),
        record: Vec::new(),
        records: Vec::new(),
        after_carriage_return: false,
    };
    for character in text.chars() {
        reader.feed(character);
    }
    reader.finish()
}

#[cfg(test)]
mod tests {
    use super::rows;

    #[test]
    fn quoted_fields_keep_delimiters_quotes_and_newlines() {
        assert_eq!(
            vec![
                vec!["Browser Version".to_owned(), "Share, %".to_owned()],
                vec!["say \"hi\"".to_owned(), "a\nb".to_owned()],
                vec![],
                vec!["x".to_owned(), String::new()],
            ],
            rows(
                "Browser Version,\"Share, %\"\r\n\"say \"\"hi\"\"\",\"a\nb\"\n\nx,",
                ','
            )
        );
    }

    #[test]
    fn tabs_delimit_when_asked() {
        assert_eq!(
            vec![vec!["a".to_owned(), "b c".to_owned()]],
            rows("a\tb c\n", '\t')
        );
    }
}
