//! The SQL subset: tokens, syntax tree and a recursive-descent parser (docs/sql.md has the grammar).
use crate::value::Value;

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Literal(Value),
    Column { table: Option<String>, name: String },
    /// A column after binding: its position in the row the expression is evaluated against.
    Slot(usize),
    /// The result of the i-th aggregate of the query, after grouping.
    Aggregate(usize),
    Unary(&'static str, Box<Expr>),
    Binary(&'static str, Box<Expr>, Box<Expr>),
    IsNull(Box<Expr>, bool),
    Between(Box<Expr>, Box<Expr>, Box<Expr>, bool),
    InList(Box<Expr>, Vec<Expr>, bool),
    Call { name: String, args: Vec<Expr>, star: bool },
}

#[derive(Clone, Debug, PartialEq)]
pub struct TableRef {
    pub table: String,
    pub alias: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SelectItem {
    pub expr: Option<Expr>, // None is `*`
    pub alias: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Select {
    pub distinct: bool,
    pub items: Vec<SelectItem>,
    pub from: Vec<TableRef>,
    pub conditions: Vec<Expr>, // ON and WHERE, as one list of conjuncts
    pub group_by: Vec<Expr>,
    pub order_by: Vec<(Expr, bool)>, // (expression, descending)
    pub limit: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ColumnDef {
    pub name: String,
    pub kind: String, // INTEGER, REAL or TEXT
    pub primary_key: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Statement {
    CreateTable { name: String, columns: Vec<ColumnDef> },
    CreateIndex { name: String, table: String, column: String },
    Insert { table: String, rows: Vec<Vec<Expr>> },
    Update { table: String, sets: Vec<(String, Expr)>, condition: Option<Expr> },
    Delete { table: String, condition: Option<Expr> },
    Select(Select),
    Explain(Select),
    Analyze,
    Begin,
    Commit,
    Rollback,
    Checkpoint,
    Set { name: String, value: String },
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Word(String), // identifier or keyword, upper-cased keywords are compared case-insensitively
    Number(String),
    Text(String),
    Symbol(&'static str),
}

const SYMBOLS: [&str; 20] = ["<=", ">=", "<>", "!=", "==", "(", ")", ",", "*", "+", "-", "/", "%", "=", "<", ">", ".", ";", "||", "?"];

fn tokenize(sql: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = sql.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    'outer: while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if c == '-' && chars.get(i + 1) == Some(&'-') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
        } else if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            tokens.push(Token::Word(chars[start..i].iter().collect()));
        } else if c.is_ascii_digit() {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            if i < chars.len() && (chars[i] == 'e' || chars[i] == 'E') {
                i += 1;
                if i < chars.len() && (chars[i] == '+' || chars[i] == '-') {
                    i += 1;
                }
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
            }
            tokens.push(Token::Number(chars[start..i].iter().collect()));
        } else if c == '\'' {
            let mut text = String::new();
            i += 1;
            loop {
                match chars.get(i) {
                    None => return Err("unterminated string".to_string()),
                    Some('\'') if chars.get(i + 1) == Some(&'\'') => {
                        text.push('\'');
                        i += 2;
                    }
                    Some('\'') => {
                        i += 1;
                        break;
                    }
                    Some(&other) => {
                        text.push(other);
                        i += 1;
                    }
                }
            }
            tokens.push(Token::Text(text));
        } else {
            for symbol in SYMBOLS {
                if chars[i..].iter().take(symbol.len()).collect::<String>() == symbol {
                    tokens.push(Token::Symbol(symbol));
                    i += symbol.len();
                    continue 'outer;
                }
            }
            return Err(format!("unexpected character {c:?}"));
        }
    }
    Ok(tokens)
}

struct Parser {
    tokens: Vec<Token>,
    at: usize,
}

const RESERVED: [&str; 28] = [
    "SELECT", "FROM", "WHERE", "GROUP", "ORDER", "BY", "LIMIT", "JOIN", "INNER", "ON", "AND", "OR", "NOT", "IS", "NULL", "BETWEEN", "IN", "AS",
    "ASC", "DESC", "INSERT", "VALUES", "UPDATE", "SET", "DELETE", "DISTINCT", "INTO", "CREATE",
];

impl Parser {
    fn peek_word(&self) -> Option<String> {
        match self.tokens.get(self.at) {
            Some(Token::Word(w)) => Some(w.to_ascii_uppercase()),
            _ => None,
        }
    }

    fn keyword(&mut self, word: &str) -> bool {
        if self.peek_word().as_deref() == Some(word) {
            self.at += 1;
            return true;
        }
        false
    }

    fn expect_keyword(&mut self, word: &str) -> Result<(), String> {
        if self.keyword(word) {
            Ok(())
        } else {
            Err(format!("expected {word} {}", self.where_am_i()))
        }
    }

    fn symbol(&mut self, symbol: &str) -> bool {
        if matches!(self.tokens.get(self.at), Some(Token::Symbol(s)) if *s == symbol) {
            self.at += 1;
            return true;
        }
        false
    }

    fn expect_symbol(&mut self, symbol: &str) -> Result<(), String> {
        if self.symbol(symbol) {
            Ok(())
        } else {
            Err(format!("expected {symbol:?} {}", self.where_am_i()))
        }
    }

    fn where_am_i(&self) -> String {
        match self.tokens.get(self.at) {
            None => "at the end of the statement".to_string(),
            Some(Token::Word(w)) => format!("near {w:?}"),
            Some(Token::Number(n)) => format!("near {n}"),
            Some(Token::Text(t)) => format!("near '{t}'"),
            Some(Token::Symbol(s)) => format!("near {s:?}"),
        }
    }

    fn identifier(&mut self) -> Result<String, String> {
        match self.tokens.get(self.at) {
            Some(Token::Word(w)) if !RESERVED.contains(&w.to_ascii_uppercase().as_str()) => {
                self.at += 1;
                Ok(w.to_ascii_lowercase())
            }
            _ => Err(format!("expected a name {}", self.where_am_i())),
        }
    }

    // Precedence, lowest first: OR, AND, NOT, comparison, + -, * / %, unary minus.
    fn expr(&mut self) -> Result<Expr, String> {
        let mut left = self.and_expr()?;
        while self.keyword("OR") {
            left = Expr::Binary("OR", Box::new(left), Box::new(self.and_expr()?));
        }
        Ok(left)
    }

    fn and_expr(&mut self) -> Result<Expr, String> {
        let mut left = self.not_expr()?;
        while self.keyword("AND") {
            left = Expr::Binary("AND", Box::new(left), Box::new(self.not_expr()?));
        }
        Ok(left)
    }

    fn not_expr(&mut self) -> Result<Expr, String> {
        if self.keyword("NOT") {
            return Ok(Expr::Unary("NOT", Box::new(self.not_expr()?)));
        }
        self.comparison()
    }

    fn comparison(&mut self) -> Result<Expr, String> {
        let left = self.sum()?;
        for (symbol, op) in [("<=", "<="), (">=", ">="), ("<>", "!="), ("!=", "!="), ("==", "="), ("=", "="), ("<", "<"), (">", ">")] {
            if self.symbol(symbol) {
                return Ok(Expr::Binary(op, Box::new(left), Box::new(self.sum()?)));
            }
        }
        if self.keyword("IS") {
            let negated = self.keyword("NOT");
            self.expect_keyword("NULL")?;
            return Ok(Expr::IsNull(Box::new(left), negated));
        }
        let negated = self.keyword("NOT");
        if self.keyword("BETWEEN") {
            let low = self.sum()?;
            self.expect_keyword("AND")?;
            return Ok(Expr::Between(Box::new(left), Box::new(low), Box::new(self.sum()?), negated));
        }
        if self.keyword("IN") {
            self.expect_symbol("(")?;
            let mut list = vec![self.expr()?];
            while self.symbol(",") {
                list.push(self.expr()?);
            }
            self.expect_symbol(")")?;
            return Ok(Expr::InList(Box::new(left), list, negated));
        }
        if negated {
            return Err(format!("expected BETWEEN or IN after NOT {}", self.where_am_i()));
        }
        Ok(left)
    }

    fn sum(&mut self) -> Result<Expr, String> {
        let mut left = self.product()?;
        loop {
            let op = if self.symbol("+") {
                "+"
            } else if self.symbol("-") {
                "-"
            } else {
                return Ok(left);
            };
            left = Expr::Binary(op, Box::new(left), Box::new(self.product()?));
        }
    }

    fn product(&mut self) -> Result<Expr, String> {
        let mut left = self.unary()?;
        loop {
            let op = if self.symbol("*") {
                "*"
            } else if self.symbol("/") {
                "/"
            } else if self.symbol("%") {
                "%"
            } else {
                return Ok(left);
            };
            left = Expr::Binary(op, Box::new(left), Box::new(self.unary()?));
        }
    }

    fn unary(&mut self) -> Result<Expr, String> {
        if self.symbol("-") {
            return Ok(match self.unary()? {
                Expr::Literal(Value::Int(i)) => Expr::Literal(Value::Int(i.wrapping_neg())),
                Expr::Literal(Value::Real(r)) => Expr::Literal(Value::Real(-r)),
                other => Expr::Unary("-", Box::new(other)),
            });
        }
        self.primary()
    }

    fn primary(&mut self) -> Result<Expr, String> {
        match self.tokens.get(self.at).cloned() {
            Some(Token::Number(text)) => {
                self.at += 1;
                if let Ok(i) = text.parse::<i64>() {
                    Ok(Expr::Literal(Value::Int(i)))
                } else {
                    text.parse::<f64>().map(|r| Expr::Literal(Value::Real(r))).map_err(|_| format!("bad number {text}"))
                }
            }
            Some(Token::Text(text)) => {
                self.at += 1;
                Ok(Expr::Literal(Value::Text(text)))
            }
            Some(Token::Symbol("(")) => {
                self.at += 1;
                let inner = self.expr()?;
                self.expect_symbol(")")?;
                Ok(inner)
            }
            Some(Token::Word(word)) => {
                if word.eq_ignore_ascii_case("NULL") {
                    self.at += 1;
                    return Ok(Expr::Literal(Value::Null));
                }
                if matches!(self.tokens.get(self.at + 1), Some(Token::Symbol("("))) {
                    self.at += 2;
                    let name = word.to_ascii_uppercase();
                    if self.symbol("*") {
                        self.expect_symbol(")")?;
                        return Ok(Expr::Call { name, args: Vec::new(), star: true });
                    }
                    let mut args = Vec::new();
                    if !self.symbol(")") {
                        args.push(self.expr()?);
                        while self.symbol(",") {
                            args.push(self.expr()?);
                        }
                        self.expect_symbol(")")?;
                    }
                    return Ok(Expr::Call { name, args, star: false });
                }
                let first = self.identifier()?;
                if self.symbol(".") {
                    return Ok(Expr::Column { table: Some(first), name: self.identifier()? });
                }
                Ok(Expr::Column { table: None, name: first })
            }
            _ => Err(format!("expected a value {}", self.where_am_i())),
        }
    }

    fn table_ref(&mut self) -> Result<TableRef, String> {
        let table = self.identifier()?;
        self.keyword("AS");
        let alias = self.identifier().unwrap_or_else(|_| table.clone());
        Ok(TableRef { table, alias })
    }

    fn select(&mut self) -> Result<Select, String> {
        let mut select = Select { distinct: self.keyword("DISTINCT"), ..Select::default() };
        loop {
            if self.symbol("*") {
                select.items.push(SelectItem { expr: None, alias: None });
            } else {
                let expr = self.expr()?;
                let alias = if self.keyword("AS") { Some(self.identifier()?) } else { None };
                select.items.push(SelectItem { expr: Some(expr), alias });
            }
            if !self.symbol(",") {
                break;
            }
        }
        if self.keyword("FROM") {
            select.from.push(self.table_ref()?);
            loop {
                if self.symbol(",") {
                    select.from.push(self.table_ref()?);
                } else if self.keyword("JOIN") || (self.keyword("INNER") && self.keyword("JOIN")) {
                    select.from.push(self.table_ref()?);
                    if self.keyword("ON") {
                        let condition = self.expr()?;
                        split_conjuncts(condition, &mut select.conditions);
                    }
                } else {
                    break;
                }
            }
        }
        if self.keyword("WHERE") {
            let condition = self.expr()?;
            split_conjuncts(condition, &mut select.conditions);
        }
        if self.keyword("GROUP") {
            self.expect_keyword("BY")?;
            select.group_by.push(self.expr()?);
            while self.symbol(",") {
                select.group_by.push(self.expr()?);
            }
        }
        if self.keyword("ORDER") {
            self.expect_keyword("BY")?;
            loop {
                let expr = self.expr()?;
                let descending = if self.keyword("DESC") { true } else { self.keyword("ASC") && false };
                select.order_by.push((expr, descending));
                if !self.symbol(",") {
                    break;
                }
            }
        }
        if self.keyword("LIMIT") {
            match self.tokens.get(self.at) {
                Some(Token::Number(n)) => {
                    select.limit = Some(n.parse().map_err(|_| format!("bad LIMIT {n}"))?);
                    self.at += 1;
                }
                _ => return Err(format!("expected a number after LIMIT {}", self.where_am_i())),
            }
        }
        Ok(select)
    }

    fn statement(&mut self) -> Result<Statement, String> {
        let word = self.peek_word().ok_or_else(|| format!("expected a statement {}", self.where_am_i()))?;
        self.at += 1;
        match word.as_str() {
            "SELECT" => Ok(Statement::Select(self.select()?)),
            "EXPLAIN" => {
                self.expect_keyword("SELECT")?;
                Ok(Statement::Explain(self.select()?))
            }
            "BEGIN" => Ok(Statement::Begin),
            "COMMIT" => Ok(Statement::Commit),
            "ROLLBACK" => Ok(Statement::Rollback),
            "ANALYZE" => Ok(Statement::Analyze),
            "CHECKPOINT" => Ok(Statement::Checkpoint),
            "SET" => {
                // Setting names may be keywords (`SET join = hash`), so any word is taken here.
                let name = match self.tokens.get(self.at) {
                    Some(Token::Word(w)) => w.to_ascii_lowercase(),
                    _ => return Err(format!("expected a setting name {}", self.where_am_i())),
                };
                self.at += 1;
                self.expect_symbol("=")?;
                let value = match self.tokens.get(self.at) {
                    Some(Token::Word(w)) => w.to_ascii_lowercase(),
                    Some(Token::Number(n)) => n.clone(),
                    Some(Token::Text(t)) => t.clone(),
                    _ => return Err(format!("expected a setting value {}", self.where_am_i())),
                };
                self.at += 1;
                Ok(Statement::Set { name, value })
            }
            "CREATE" => {
                if self.keyword("TABLE") {
                    let name = self.identifier()?;
                    self.expect_symbol("(")?;
                    let mut columns = Vec::new();
                    loop {
                        let column = self.identifier()?;
                        let kind = match self.peek_word().as_deref() {
                            Some("INTEGER") | Some("INT") => "INTEGER",
                            Some("REAL") | Some("DOUBLE") | Some("FLOAT") => "REAL",
                            Some("TEXT") | Some("VARCHAR") => "TEXT",
                            _ => return Err(format!("expected a column type (INTEGER, REAL or TEXT) {}", self.where_am_i())),
                        };
                        self.at += 1;
                        let primary_key = self.keyword("PRIMARY");
                        if primary_key {
                            self.expect_keyword("KEY")?;
                        }
                        columns.push(ColumnDef { name: column, kind: kind.to_string(), primary_key });
                        if !self.symbol(",") {
                            break;
                        }
                    }
                    self.expect_symbol(")")?;
                    Ok(Statement::CreateTable { name, columns })
                } else if self.keyword("INDEX") {
                    let name = self.identifier()?;
                    self.expect_keyword("ON")?;
                    let table = self.identifier()?;
                    self.expect_symbol("(")?;
                    let column = self.identifier()?;
                    self.expect_symbol(")")?;
                    Ok(Statement::CreateIndex { name, table, column })
                } else {
                    Err(format!("expected TABLE or INDEX {}", self.where_am_i()))
                }
            }
            "INSERT" => {
                self.expect_keyword("INTO")?;
                let table = self.identifier()?;
                self.expect_keyword("VALUES")?;
                let mut rows = Vec::new();
                loop {
                    self.expect_symbol("(")?;
                    let mut row = vec![self.expr()?];
                    while self.symbol(",") {
                        row.push(self.expr()?);
                    }
                    self.expect_symbol(")")?;
                    rows.push(row);
                    if !self.symbol(",") {
                        break;
                    }
                }
                Ok(Statement::Insert { table, rows })
            }
            "UPDATE" => {
                let table = self.identifier()?;
                self.expect_keyword("SET")?;
                let mut sets = Vec::new();
                loop {
                    let column = self.identifier()?;
                    self.expect_symbol("=")?;
                    sets.push((column, self.expr()?));
                    if !self.symbol(",") {
                        break;
                    }
                }
                let condition = if self.keyword("WHERE") { Some(self.expr()?) } else { None };
                Ok(Statement::Update { table, sets, condition })
            }
            "DELETE" => {
                self.expect_keyword("FROM")?;
                let table = self.identifier()?;
                let condition = if self.keyword("WHERE") { Some(self.expr()?) } else { None };
                Ok(Statement::Delete { table, condition })
            }
            other => Err(format!("unknown statement {other}")),
        }
    }
}

/// `a AND b AND c` as the list [a, b, c].
pub fn split_conjuncts(expr: Expr, out: &mut Vec<Expr>) {
    match expr {
        Expr::Binary("AND", left, right) => {
            split_conjuncts(*left, out);
            split_conjuncts(*right, out);
        }
        other => out.push(other),
    }
}

pub fn parse(sql: &str) -> Result<Statement, String> {
    let mut parser = Parser { tokens: tokenize(sql)?, at: 0 };
    let statement = parser.statement()?;
    parser.symbol(";");
    if parser.at != parser.tokens.len() {
        return Err(format!("unexpected text {}", parser.where_am_i()));
    }
    Ok(statement)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn select(sql: &str) -> Select {
        match parse(sql).unwrap() {
            Statement::Select(s) => s,
            other => panic!("not a select: {other:?}"),
        }
    }

    fn column(name: &str) -> Box<Expr> {
        Box::new(Expr::Column { table: None, name: name.to_string() })
    }

    fn int(i: i64) -> Box<Expr> {
        Box::new(Expr::Literal(Value::Int(i)))
    }

    #[test]
    fn precedence() {
        let s = select("SELECT 1 + 2 * 3 - 4, a OR b AND NOT c = 1");
        assert_eq!(
            s.items[0].expr,
            Some(Expr::Binary("-", Box::new(Expr::Binary("+", int(1), Box::new(Expr::Binary("*", int(2), int(3))))), int(4)))
        );
        let c_equals_one = Expr::Binary("=", column("c"), int(1));
        assert_eq!(
            s.items[1].expr,
            Some(Expr::Binary("OR", column("a"), Box::new(Expr::Binary("AND", column("b"), Box::new(Expr::Unary("NOT", Box::new(c_equals_one)))))))
        );
    }

    #[test]
    fn where_and_on_become_one_list_of_conjuncts() {
        let s = select("select * from orders o join users as u on o.user_id = u.id and u.age > 30 where o.total >= 5 and (a or b)");
        assert_eq!(s.from, vec![TableRef { table: "orders".into(), alias: "o".into() }, TableRef { table: "users".into(), alias: "u".into() }]);
        assert_eq!(s.conditions.len(), 4);
        assert!(matches!(s.conditions[3], Expr::Binary("OR", _, _)));
    }

    #[test]
    fn clauses() {
        let s = select("SELECT DISTINCT kind, COUNT(*) AS n, SUM(x) FROM t WHERE x BETWEEN 1 AND 5 AND y NOT IN (1, 2) GROUP BY kind ORDER BY 2 DESC, kind LIMIT 10;");
        assert!(s.distinct);
        assert_eq!(s.items[1].alias.as_deref(), Some("n"));
        assert_eq!(s.items[1].expr, Some(Expr::Call { name: "COUNT".into(), args: vec![], star: true }));
        assert_eq!(s.conditions.len(), 2);
        assert!(matches!(s.conditions[1], Expr::InList(_, _, true)));
        assert_eq!(s.order_by.iter().map(|o| o.1).collect::<Vec<_>>(), vec![true, false]);
        assert_eq!(s.limit, Some(10));
    }

    #[test]
    fn literals() {
        let s = select("SELECT -5, 2.5, 1e3, 'it''s', NULL, x IS NOT NULL");
        let values: Vec<_> = s.items.iter().take(5).map(|i| i.expr.clone().unwrap()).collect();
        assert_eq!(
            values,
            vec![
                Expr::Literal(Value::Int(-5)),
                Expr::Literal(Value::Real(2.5)),
                Expr::Literal(Value::Real(1000.0)),
                Expr::Literal(Value::Text("it's".into())),
                Expr::Literal(Value::Null)
            ]
        );
        assert_eq!(s.items[5].expr, Some(Expr::IsNull(column("x"), true)));
    }

    #[test]
    fn statements() {
        assert_eq!(
            parse("CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT, score REAL)").unwrap(),
            Statement::CreateTable {
                name: "t".into(),
                columns: vec![
                    ColumnDef { name: "id".into(), kind: "INTEGER".into(), primary_key: true },
                    ColumnDef { name: "name".into(), kind: "TEXT".into(), primary_key: false },
                    ColumnDef { name: "score".into(), kind: "REAL".into(), primary_key: false }
                ]
            }
        );
        assert!(matches!(parse("insert into t values (1, 'a', 2.0), (2, 'b', NULL)").unwrap(), Statement::Insert { rows, .. } if rows.len() == 2));
        assert!(matches!(parse("UPDATE t SET score = score + 1, name = 'z' WHERE id = 3").unwrap(), Statement::Update { sets, condition: Some(_), .. } if sets.len() == 2));
        assert!(matches!(parse("DELETE FROM t").unwrap(), Statement::Delete { condition: None, .. }));
        assert_eq!(parse("create index by_name on t(name)").unwrap(), Statement::CreateIndex { name: "by_name".into(), table: "t".into(), column: "name".into() });
        assert_eq!(parse("SET plan = scan").unwrap(), Statement::Set { name: "plan".into(), value: "scan".into() });
        assert_eq!(parse("SET join = hash").unwrap(), Statement::Set { name: "join".into(), value: "hash".into() });
    }

    #[test]
    fn errors_say_where() {
        for (sql, part) in [
            ("SELECT FROM t", "expected a name near \"FROM\""),
            ("SELECT a FROM", "expected a name at the end"),
            ("SELECT 'abc", "unterminated string"),
            ("SELECT a FROM t WHERE", "expected a value at the end"),
            ("SELECT a b c FROM t", "unexpected text"),
            ("CREATE TABLE t (a BLOB)", "expected a column type"),
            ("FROB t", "unknown statement FROB"),
            ("SELECT a FROM t LIMIT x", "expected a number after LIMIT"),
        ] {
            let error = parse(sql).unwrap_err();
            assert!(error.contains(part), "{sql}: {error}");
        }
    }
}
