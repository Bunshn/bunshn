//! What changed, in words for users, newest first. The list is `whats_new.md` beside this file:
//! part of the program, so it is there without a connection.

use crate::Product;

const LIST: &str = include_str!("whats_new.md");

/// Every sentence for `product`, newest first.
pub(crate) fn entries(product: Product) -> Vec<&'static str> {
    of(LIST, product)
}

fn of(list: &str, product: Product) -> Vec<&str> {
    let other = match product {
        Product::Desktop => "(phone)",
        Product::Phone => "(computer)",
    };
    list.lines()
        .filter_map(|line| line.strip_prefix("- "))
        .map(str::trim)
        .filter(|line| !line.ends_with(other))
        .map(|line| {
            line.trim_end_matches("(computer)")
                .trim_end_matches("(phone)")
                .trim_end()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_app_gets_its_own_sentences() {
        let list = "<!-- - no entry\n -->\n- Both.\n- Mine. (computer)\n- Theirs. (phone)\n";
        assert_eq!(of(list, Product::Desktop), ["Both.", "Mine."]);
        assert_eq!(of(list, Product::Phone), ["Both.", "Theirs."]);
        assert!(!entries(Product::Desktop).is_empty());
    }
}
