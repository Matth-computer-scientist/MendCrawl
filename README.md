# MendCrawl

Un framework de web scraping en Rust qui **se répare tout seul** quand un
sélecteur CSS casse suite à un changement de mise en page.

## Le problème

Le scraping classique est fragile : un site change une classe CSS
(`span.price` devient `span.product-price`) et tout le pipeline
d'extraction tombe silencieusement à zéro, jusqu'à ce que quelqu'un
s'en aperçoive et corrige le sélecteur à la main.

MendCrawl automatise cette réparation :

1. **Extraction déterministe en Rust** (`resilio-core`) — HTTP async
   (`reqwest`/`tokio`), parsing HTML (`scraper`), validation de type
   (le prix doit être un `float`, sinon c'est une casse).
2. **Détection de casse** — un sélecteur qui ne matche rien, ou dont
   la valeur ne correspond pas au type attendu, déclenche un événement
   de casse.
3. **Réparation assistée par LLM** (`resilio-heal`) — uniquement à ce
   moment-là, l'API Claude reçoit le HTML actuel (tronqué), l'ancien
   sélecteur, et le type attendu. Elle propose 2-3 sélecteurs candidats.
4. **Validation par exécution, pas par confiance aveugle** — chaque
   candidat est testé contre le HTML réel avant d'être accepté. Un
   candidat qui ne matche rien ou renvoie le mauvais type est rejeté,
   quelle que soit la confiance annoncée par le LLM.
5. **Persistance** — le sélecteur validé est stocké en SQLite. Le LLM
   n'est plus jamais rappelé pour ce cas précis.

Le LLM ne fait **jamais** l'extraction elle-même : il ne fait que
proposer des sélecteurs candidats, qui restent exécutés et validés
par du code Rust déterministe.

### Ce qui différencie MendCrawl

- **Réparation heuristique avant appel LLM** — avant même de contacter
  Claude, MendCrawl cherche un élément dont la classe/tag est
  textuellement proche de l'ancien sélecteur cassé (ex: `price` renommé
  en `product-price`). Si un candidat heuristique passe la validation
  par exécution, le LLM n'est jamais appelé : gain de coût et de
  latence sur le cas le plus fréquent (un simple renommage de classe).
  Voir [`heuristics.rs`](crates/resilio-core/src/heuristics.rs).
- **Détection proactive de dérive structurelle** — à chaque run,
  MendCrawl calcule une empreinte du squelette DOM de la page (tags,
  classes, profondeur — indépendante du contenu texte) et la compare à
  celle du run précédent. Un changement structurel important est
  signalé même si l'extraction réussit encore, comme signal d'alerte
  précoce avant qu'un sélecteur ne casse franchement. Voir
  [`drift.rs`](crates/resilio-core/src/drift.rs).
- **Fallback rendu JavaScript (headless Chrome)** — activable via la
  feature Cargo `js-render`. Si l'extraction statique échoue sur un
  champ requis et que la page ressemble à une coquille JS vide (peu de
  texte visible), MendCrawl relance un rendu headless avant
  d'abandonner. Off par défaut pour garder le cœur léger. Voir
  [`render.rs`](crates/resilio-core/src/render.rs).
- **Auditabilité complète** — chaque candidat testé (heuristique ou
  LLM), accepté ou rejeté, est enregistré avec son raisonnement dans
  la table `repair_attempts`. `resilio history` affiche cet historique ;
  `resilio rollback` annule une réparation persistée qui s'avère
  fausse, pour forcer une nouvelle tentative au run suivant. Voir
  [`store.rs`](crates/resilio-core/src/store.rs).
- **Performance mesurable, pas juste affirmée** — `resilio bench`
  isole le cœur d'extraction (sans I/O réseau) et mesure son débit
  réel. En release : **~2900 pages/sec** (≈345µs/page) sur la fixture
  de test à 3 champs, contre ~290 pages/sec en debug — un rappel que
  toute comparaison de performance doit se faire en `--release`.

## Structure du workspace

```
crates/
├── resilio-core/   # extraction : HTTP, HTML, schéma, détection de casse, SQLite
├── resilio-heal/   # réparation : prompt, appel API Claude, validation des candidats
└── resilio-cli/    # binaire `resilio`
```

## Installation

```bash
git clone <repo>
cd MendCrawl
cp .env.example .env   # renseigner ANTHROPIC_API_KEY
cargo build --workspace
```

## Exemple d'usage

Configuration déclarative par site (`examples/site.yaml`) :

```yaml
name: widget-shop
base_url: "https://example-widget-shop.test"

targets:
  - url: "https://example-widget-shop.test/widget-pro-3000"

schema:
  fields:
    title:
      selector: "h1.product-title"
      type: string
      required: true
    price:
      selector: "span.price"
      type: float
      required: true
      clean_regex: "[^0-9.]"

output:
  format: json
  path: "./output/results.json"

healing:
  enabled: true
  max_candidates: 3
  min_confidence: 0.6
  persist_to: "./output/healed_selectors.sqlite"
```

Lancer un crawl :

```bash
cargo run -p resilio-cli -- run --config examples/site.yaml
```

Pour activer le fallback JS (nécessite Chrome/Chromium installé) :

```bash
cargo run -p resilio-cli --features js-render -- run --config examples/site.yaml
```

Consulter l'historique des réparations (acceptées et rejetées) :

```bash
cargo run -p resilio-cli -- history --config examples/site.yaml
```

Annuler une réparation persistée pour forcer une nouvelle tentative :

```bash
cargo run -p resilio-cli -- rollback --config examples/site.yaml --field price
```

Mesurer le débit d'extraction (toujours en `--release` pour un chiffre honnête) :

```bash
cargo run --release -p resilio-cli -- bench --config examples/site.yaml --html tests/fixtures/page_ok.html --iterations 200000
```

À la fin du run, un résumé s'affiche :

```
--- MendCrawl run summary ---
pages crawled:        1
selectors repaired:   1 (heuristic: 1, llm: 0)
drift warnings:       0
definitive failures:  0
```

## La réparation en action (démo reproductible)

Le dossier `tests/fixtures/` contient deux versions de la même page :

- `page_ok.html` — le prix est dans `span.price`
- `page_broken.html` — après un "redesign" simulé, le prix est passé
  dans `span.product-price` ; l'ancien sélecteur ne matche plus rien

Le test d'intégration `crates/resilio-heal/tests/integration_heal.rs`
rejoue exactement ce scénario :

```
$ cargo test -p resilio-heal --test integration_heal

running 2 tests
test detects_breakage_after_site_redesign ... ok
test heals_and_persists_repaired_selector ... ok
```

Détail de ce qui se passe dans `heals_and_persists_repaired_selector` :

1. `span.price` est exécuté contre `page_broken.html` → aucun match →
   casse détectée.
2. Des candidats (simulant une réponse LLM) sont proposés, dont
   `span.product-price` avec une confiance de 0.92.
3. Chaque candidat est **exécuté** contre le HTML réel : seul
   `span.product-price` matche et produit un `float` valide (`54.99`) ;
   le candidat à faible confiance est rejeté car son sélecteur ne
   matche rien.
4. Le sélecteur validé est persisté en SQLite (`healed_selectors`
   table) pour ce site/ce champ — un run ultérieur le réutilisera
   directement sans rappeler le LLM.

Pour tester avec un vrai appel à l'API Claude (nécessite
`ANTHROPIC_API_KEY`), utilisez la commande `run` du CLI sur un site
dont vous avez modifié le HTML localement, ou pointez `targets` vers
une page que vous savez avoir changé de structure.

## Tests

```bash
cargo test --workspace
```

- `resilio-core` : parsing typé, détection de casse, robots.txt,
  round-trip SQLite, validation du schéma YAML.
- `resilio-heal` : parsing de la réponse LLM (y compris avec fence
  markdown), validation des candidats par exécution réelle, pipeline
  de réparation de bout en bout — y compris un test qui prouve que la
  réparation heuristique résout le scénario de redesign **sans aucun
  appel LLM**.

## Ce qui n'est pas encore fait

- Pas de scheduler multi-site / crawl périodique (le `crawl.frequency`
  mentionné dans le schéma cible n'est pas encore implémenté).
- Le CLI n'a qu'une commande `run` (pas encore d'inspection de
  l'historique de casse ou des sélecteurs réparés).
- XPath n'est pas supporté, uniquement CSS (`scraper`).
