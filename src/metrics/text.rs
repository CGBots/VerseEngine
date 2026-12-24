//! Écriture du format texte de Prometheus.

use std::fmt::Write;

#[derive(Default)]
pub struct Page(String);

/// Étiquettes d'une valeur : `[("window", "5m")]`.
pub type Labels<'a> = &'a [(&'a str, &'a str)];

fn labels(out: &mut String, labels: Labels) {
    if labels.is_empty() {
        return;
    }
    out.push('{');
    for (i, (k, v)) in labels.iter().enumerate() {
        let v = v.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n");
        let _ = write!(out, "{}{k}=\"{v}\"", if i > 0 { "," } else { "" });
    }
    out.push('}');
}

impl Page {
    fn head(&mut self, name: &str, kind: &str, help: &str) {
        let _ = writeln!(self.0, "# HELP {name} {help}\n# TYPE {name} {kind}");
    }

    fn value(&mut self, name: &str, l: Labels, value: f64) {
        self.0.push_str(name);
        labels(&mut self.0, l);
        let _ = writeln!(self.0, " {value}");
    }

    /// Valeur qui monte et descend.
    pub fn gauge(&mut self, name: &str, help: &str, value: f64) {
        self.gauges(name, help, &[(&[], value)]);
    }

    pub fn gauges(&mut self, name: &str, help: &str, values: &[(Labels, f64)]) {
        self.family(name, "gauge", help, values);
    }

    /// Total depuis le démarrage : Prometheus en tire un débit (`rate`).
    pub fn counter(&mut self, name: &str, help: &str, value: f64) {
        self.counters(name, help, &[(&[], value)]);
    }

    pub fn counters(&mut self, name: &str, help: &str, values: &[(Labels, f64)]) {
        self.family(name, "counter", help, values);
    }

    fn family(&mut self, name: &str, kind: &str, help: &str, values: &[(Labels, f64)]) {
        if values.is_empty() {
            return;
        }
        self.head(name, kind, help);
        for (l, v) in values {
            self.value(name, l, *v);
        }
    }

    /// `counts` : nombre de mesures par tranche (pas cumulé), la dernière sans borne.
    pub fn histogram(&mut self, name: &str, help: &str, bounds: &[f64], counts: &[u64], sum: f64) {
        self.head(name, "histogram", help);
        let mut total = 0;
        for (i, n) in counts.iter().enumerate() {
            total += n;
            let le = bounds.get(i).map_or("+Inf".to_string(), f64::to_string);
            self.value(&format!("{name}_bucket"), &[("le", &le)], total as f64);
        }
        self.value(&format!("{name}_sum"), &[], sum);
        self.value(&format!("{name}_count"), &[], total as f64);
    }

    pub fn finish(self) -> String {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_labels_and_histograms_are_written() {
        let mut p = Page::default();
        p.gauges("ve_a", "Aide.", &[(&[("k", "a\"b\\c"), ("l", "x")], 1.5), (&[], 2.0)]);
        p.counters("ve_none", "Rien.", &[]);
        p.histogram("ve_h", "Durées.", &[0.1, 1.0], &[2, 1, 3], 9.5);
        assert_eq!(
            p.finish(),
            "# HELP ve_a Aide.\n# TYPE ve_a gauge\nve_a{k=\"a\\\"b\\\\c\",l=\"x\"} 1.5\nve_a 2\n\
             # HELP ve_h Durées.\n# TYPE ve_h histogram\nve_h_bucket{le=\"0.1\"} 2\nve_h_bucket{le=\"1\"} 3\nve_h_bucket{le=\"+Inf\"} 6\nve_h_sum 9.5\nve_h_count 6\n"
        );
    }
}
