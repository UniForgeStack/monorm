//! Back relations that the schema leaves out (D6): a foreign key with no relation back on its target gets one.
//! It runs after the `logical` phase and before the `storage` phase, so the engine and `related:` paths see the field.

use crate::ir::{ConstraintIr, ModelIr, RelKind, RelationIr, SchemaIr};
use std::collections::BTreeSet;

/// The default back name: a to-many `<source>_set`, or the bare lower-case source name for a unique key.
/// The label and the prefix never reach it.
fn back_name(source: &ModelIr, one: bool) -> String {
    let lower = source.name.to_lowercase();
    if one { lower } else { format!("{lower}_set") }
}

/// Whether the key columns hold at most one row for each value.
fn unique_key(model: &ModelIr, columns: &[String]) -> bool {
    let set: BTreeSet<&str> = columns.iter().map(String::as_str).collect();
    let by_column = |list: &[String]| list.len() == columns.len() && list.iter().all(|c| set.contains(c.as_str()));
    if by_column(&model.primary_key) {
        return true;
    }
    let field = |name: &str| model.fields.iter().find(|f| f.column == name || f.name == name);
    if let [only] = columns {
        if field(only).is_some_and(|f| f.unique || f.primary_key) {
            return true;
        }
    }
    model.indexes.iter().any(|i| i.unique && i.where_.is_none() && by_column(&i.columns.iter().filter_map(|c| c.field.clone()).collect::<Vec<_>>()))
        || model.constraints.iter().any(|c| matches!(c, ConstraintIr::Unique { fields: u, .. } if by_column(u)))
}

/// Adds the missing back relations. Fails when two added names clash, or when an added name equals a member of the model.
pub fn add(ir: &mut SchemaIr) -> Result<(), String> {
    let views: BTreeSet<String> = ir.behavior.model_views.iter().map(|v| v.model.clone()).collect();
    // A key of a join model that a many-to-many relation uses already has the relation as its way back.
    let joined: BTreeSet<(&str, &str)> = ir.models.iter().flat_map(|m| &m.relations).filter_map(|r| r.through.as_ref())
        .flat_map(|t| [(t.model.as_str(), t.source.as_str()), (t.model.as_str(), t.target.as_str())]).collect();
    // (target index, back relation, the foreign key that asks for it)
    let mut added: Vec<(usize, RelationIr, String)> = vec![];
    for source in &ir.models {
        let id = source.identity();
        if views.contains(&id) {
            continue;
        }
        for r in source.relations.iter().filter(|r| r.foreign_key && !r.from.is_empty() && r.through.is_none() && r.path.is_empty()) {
            if r.from.len() == 1 && joined.contains(&(id.as_str(), r.from[0].as_str())) {
                continue;
            }
            let Some(t) = ir.models.iter().position(|m| m.identity() == r.target) else { continue };
            let target = &ir.models[t];
            let present = target.relations.iter().any(|o| !o.foreign_key && o.target == id && o.from == r.to && o.to == r.from)
                || added.iter().any(|(i, o, _)| *i == t && o.target == id && o.from == r.to && o.to == r.from);
            if present {
                continue;
            }
            let one = unique_key(source, &r.from);
            let back = RelationIr {
                name: back_name(source, one),
                kind: if one { RelKind::One } else { RelKind::Many },
                target: id.clone(),
                from: r.to.clone(),
                to: r.from.clone(),
                foreign_key: false,
                on_delete: None,
                on_update: None,
                deferrable: None,
                fk_name: None,
                through: None,
                label: None,
                join_label: None,
                owns: false,
                path: vec![],
                constraint: true,
                conditions: vec![],
                members: vec![],
            };
            added.push((t, back, format!("{id}.{}", r.name)));
        }
    }
    for (n, (t, back, by)) in added.iter().enumerate() {
        let model = &ir.models[*t];
        let hint = "write the back field with its own name";
        if model.fields.iter().any(|f| f.name == back.name) || model.relations.iter().any(|o| o.name == back.name) {
            return Err(format!("{by} adds the back field {}.{}, which is already a member of {}; {hint}", model.identity(), back.name, model.identity()));
        }
        if let Some((_, _, other)) = added[..n].iter().find(|(i, o, _)| i == t && o.name == back.name) {
            return Err(format!("{other} and {by} both add the back field {}.{}; {hint}", model.identity(), back.name));
        }
    }
    for (t, back, _) in added {
        ir.models[t].relations.push(back);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    fn compile(schema: &str) -> Result<crate::ir::SchemaIr, String> {
        crate::dsl::compile(schema, None)
    }

    fn back(ir: &crate::ir::SchemaIr, model: &str) -> Vec<(String, crate::ir::RelKind, String)> {
        let m = ir.models.iter().find(|m| m.name == model).unwrap();
        m.relations.iter().filter(|r| !r.foreign_key).map(|r| (r.name.clone(), r.kind, r.target.clone())).collect()
    }

    const SHOP: &str = "model Shop {\n id Int @id\n}\n";

    #[test]
    fn a_foreign_key_with_no_back_field_adds_the_set_name() {
        let ir = compile(&format!("{SHOP}model OrderItem {{\n id Int @id\n shop_id Int\n shop Shop @relation(fields: [shop_id], references: [id])\n}}")).unwrap();
        assert_eq!(back(&ir, "Shop"), vec![("orderitem_set".to_owned(), crate::ir::RelKind::Many, "OrderItem".to_owned())]);
        let r = &ir.models[0].relations[0];
        assert_eq!((r.from.as_slice(), r.to.as_slice(), r.foreign_key), ([String::from("id")].as_slice(), [String::from("shop_id")].as_slice(), false));
    }

    #[test]
    fn a_unique_foreign_key_adds_a_to_one_field() {
        let ir = compile(&format!("{SHOP}model Detail {{\n id Int @id\n shop_id Int @unique\n shop Shop @relation(fields: [shop_id], references: [id])\n}}")).unwrap();
        assert_eq!(back(&ir, "Shop"), vec![("detail".to_owned(), crate::ir::RelKind::One, "Detail".to_owned())]);
    }

    #[test]
    fn a_written_back_field_keeps_its_name_and_adds_nothing() {
        let ir = compile("model Shop {\n id Int @id\n orders Order[]\n}\nmodel Order {\n id Int @id\n shop_id Int\n shop Shop @relation(fields: [shop_id], references: [id])\n}").unwrap();
        assert_eq!(back(&ir, "Shop"), vec![("orders".to_owned(), crate::ir::RelKind::Many, "Order".to_owned())]);
    }

    #[test]
    fn two_added_names_that_clash_name_both_relations() {
        let e = compile(&format!("{SHOP}model Follow {{\n id Int @id\n a_id Int\n b_id Int\n a Shop @relation(\"a\", fields: [a_id], references: [id])\n b Shop @relation(\"b\", fields: [b_id], references: [id])\n}}")).unwrap_err();
        assert!(e.contains("Follow.a and Follow.b both add the back field Shop.follow_set") && e.contains("write the back field with its own name"), "{e}");
    }

    #[test]
    fn an_added_name_equal_to_a_member_is_an_error() {
        let e = compile("model Shop {\n id Int @id\n order_set Int\n}\nmodel Order {\n id Int @id\n shop_id Int\n shop Shop @relation(fields: [shop_id], references: [id])\n}").unwrap_err();
        assert!(e.contains("Order.shop adds the back field Shop.order_set, which is already a member of Shop"), "{e}");
    }

    #[test]
    fn a_self_reference_gets_a_back_field_on_its_own_model() {
        let ir = compile("model Node {\n id Int @id\n parent_id Int?\n parent Node? @relation(fields: [parent_id], references: [id])\n}").unwrap();
        assert_eq!(back(&ir, "Node"), vec![("node_set".to_owned(), crate::ir::RelKind::Many, "Node".to_owned())]);
    }

    #[test]
    fn the_keys_of_a_join_model_that_a_many_to_many_uses_add_no_back_field() {
        let ir = compile("model Person {\n id Int @id\n following Person[] @relation(through: Follow, through_fields: [follower, followee])\n followers Person[] @relation(through: Follow, through_fields: [followee, follower])\n}\nmodel Follow {\n id Int @id\n follower_id Int\n followee_id Int\n follower Person @relation(\"a\", fields: [follower_id], references: [id])\n followee Person @relation(\"b\", fields: [followee_id], references: [id])\n}").unwrap();
        assert!(back(&ir, "Person").iter().all(|(n, _, _)| n == "following" || n == "followers"), "{:?}", back(&ir, "Person"));
    }
}
