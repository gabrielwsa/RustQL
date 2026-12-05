# tiberius 0.13.0 (cópia com um ajuste)

Cópia do crate `tiberius` 0.13.0 do crates.io, usada via `[patch.crates-io]` no
`Cargo.toml` da raiz. Única mudança: `src/tds/codec/column_data/money.rs` (`decode`)
devolve money/smallmoney como `ColumnData::Numeric` de escala 4 em vez de `f64`
(o f64 arredondava valores acima de ~9·10¹¹; B11). Exemplos, testes e dev-dependencies
do crate original foram tirados. Ao atualizar o tiberius, refazer o ajuste ou remover
a cópia se a versão nova já decodificar money sem f64.
