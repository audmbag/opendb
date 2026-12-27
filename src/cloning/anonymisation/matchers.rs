//! The personal data recognized by the name of their column, such as `email` or `date_of_birth`, with the
//! transformation proposed for each: the catalog of opendb, ported from clonio.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::cloning::anonymisation::Transformation;

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Sensitivity {
    Low,
    Medium,
    High,
    Critical,
}

#[derive(Debug, Deserialize)]
struct Definition {
    key: String,
    group: String,
    sensitivity: Sensitivity,
    patterns: Vec<String>,
    transformation: Transformation,
}

/// A kind of personal data, named by the page in its language from its key and its group.
#[derive(Debug)]
pub struct Matcher {
    pub key: String,
    pub group: String,
    pub sensitivity: Sensitivity,
    patterns: Vec<Regex>,
    pub transformation: Transformation,
}

static MATCHERS: LazyLock<Vec<Matcher>> = LazyLock::new(|| {
    let definitions: Vec<Definition> =
        serde_json::from_str(include_str!("pii-matchers.json")).expect("the catalog of personal data is valid JSON");

    definitions
        .into_iter()
        .map(|definition| Matcher {
            patterns: definition
                .patterns
                .iter()
                .map(|pattern| Regex::new(pattern).expect("the patterns of personal data are valid"))
                .collect(),
            key: definition.key,
            group: definition.group,
            sensitivity: definition.sensitivity,
            transformation: definition.transformation,
        })
        .collect()
});

/// The tables whose rows are things, in French, where `nom` names a thing as well as a person: whole words of the name
/// of the table, singular or plural.
static THINGS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix) (^|_) (
            categorie | produit | article | marque | modele | ville | commune | quartier | province | region | pays |
            continent | langue | devise | role | permission | service | departement | statut | type | groupe | tag |
            etiquette | theme | magasin | boutique | entrepot | rayon | salle | cours | matiere | projet | tache |
            menu | plat | ingredient | unite | taxe | banque
        ) s? (_|$)",
    )
    .expect("the pattern is valid")
});

/// The first kind of personal data whose patterns match the name of the column. A table no word tells to hold things
/// is taken for one of people: a name proposed for nothing costs less than one copied as it is.
pub fn detect(table: &str, column: &str) -> Option<&'static Matcher> {
    if column.eq_ignore_ascii_case("nom") && THINGS.is_match(table) {
        return None;
    }

    MATCHERS
        .iter()
        .find(|matcher| matcher.patterns.iter().any(|pattern| pattern.is_match(column)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn personal_data_is_recognized_by_its_column() {
        assert_eq!(
            detect("clients", "email").map(|matcher| matcher.key.as_str()),
            Some("email_address")
        );
        assert_eq!(
            detect("clients", "Contact_Email").map(|matcher| matcher.key.as_str()),
            Some("email_address")
        );
        assert_eq!(
            detect("clients", "prenom").map(|matcher| matcher.key.as_str()),
            Some("first_name")
        );
        assert_eq!(
            detect("clients", "date_of_birth").map(|matcher| matcher.key.as_str()),
            Some("date_of_birth")
        );
        // A region takes a region, not a town.
        assert_eq!(
            detect("clients", "region").map(|matcher| matcher.key.as_str()),
            Some("state_province")
        );
        assert_eq!(
            detect("clients", "nom").map(|matcher| matcher.key.as_str()),
            Some("last_name")
        );
        assert!(detect("categories", "nom").is_none());
        assert!(detect("Produits", "nom").is_none());
        assert!(detect("stagiaires", "nom").is_some());
        assert!(detect("clients", "department").is_none());
        assert!(detect("clients", "created_at").is_none());
        assert!(detect("clients", "quantity").is_none());
    }

    #[test]
    fn every_matcher_proposes_a_transformation_opendb_knows() {
        assert!(MATCHERS.len() > 80);
    }
}
