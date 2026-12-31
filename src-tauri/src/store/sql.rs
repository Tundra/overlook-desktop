//! SQLite functions and fragments that Diesel's query builder has no form of.

use diesel::define_sql_function;
use diesel::dsl::sql;
use diesel::expression::{AsExpression, SqlLiteral, UncheckedBind};
use diesel::sql_types::{BigInt, Binary, Bool, Nullable, Text};
use serde::Serialize;

use super::StoreError;

define_sql_function! {
    #[sql_name = "MIN"]
    fn least(a: BigInt, b: BigInt) -> BigInt;
}
define_sql_function! {
    /// 1-based, 0 when absent.
    fn instr(text: Text, part: Text) -> Integer;
}
define_sql_function! {
    #[sql_name = "LENGTH"]
    fn byte_length(blob: Nullable<Binary>) -> Nullable<Integer>;
}
define_sql_function! {
    fn random() -> BigInt;
}

pub(super) type IsIn =
    SqlLiteral<Bool, UncheckedBind<SqlLiteral<Bool>, <String as AsExpression<Text>>::Expression>>;

/// `column IN (list)` with the list as one value: SQLite limits how many a statement can bind.
pub(super) fn is_in(column: &str, list: &[impl Serialize]) -> Result<IsIn, StoreError> {
    let list = serde_json::to_string(list)?;
    Ok(
        sql::<Bool>(&format!("{column} IN (SELECT value FROM json_each("))
            .bind::<Text, _>(list)
            .sql("))"),
    )
}

/// 32 random hex digits.
pub(super) fn new_epoch() -> SqlLiteral<Text> {
    sql("lower(hex(randomblob(16)))")
}
