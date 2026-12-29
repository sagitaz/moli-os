# Nuki

- Les serrures d'un compte Nuki Web, par l'API officielle (`api.nuki.io`), donc par Internet. La
  serrure doit y être reliée : Wi-Fi intégré, pont Nuki ou Thread. Sans cela, elle est hors ligne ici.
- Lecture : `locked`, `lock_state`, `contact` (capteur de porte associé), `battery_low`, et selon le
  modèle `battery` (%) et `charging`.
- **Commandes** : `locked` (verrouiller, déverrouiller) et `control` : `unlock_then_lock`
  (Lock'n'Go) et, seulement avec `latch = true`, `open_door` et `open_door_then_lock`, qui tirent la
  gâche : la porte s'ouvre.
- **Déverrouiller ou ouvrir attend toujours une personne** quand l'ordre vient d'un agent, d'un script
  ou du tableau de bord sans code. Verrouiller passe. Les mots de `control` disent tous « open » ou
  « unlock », car c'est au mot que la garde reconnaît une ouverture : ne pas les renommer « unlatch »
  ou « lock_n_go ».
- Nuki répond avant que la serrure ne bouge : un ordre accepté n'est pas montré comme fait. La serrure
  est relue toutes les 2 s pendant 30 s, et c'est elle qui dit son état. Un ordre de verrouiller qui
  n'aboutit pas devient un avertissement. Un ordre n'est jamais envoyé deux fois ; sans réponse claire,
  l'issue est dite inconnue.
- Un tour de clé à la main se voit au relevé suivant (30 s par défaut). Les webhooks de Nuki demandent
  un accès « Advanced API » et une adresse publique : non utilisés.
- **Réglage depuis le tableau de bord** (Système, « Serrure Nuki ») : un propriétaire colle le jeton,
  voit les serrures qu'il montre, choisit la gâche et ajoute, sans toucher à `moli.toml` ni redémarrer.
  Le droit de manœuvrer (`smartlock.action`) ne se vérifie pas sans bouger une serrure : s'il manque,
  c'est le premier ordre qui le dit.
- **Tuile** : sur l'Accueil dès l'ajout, sans pièce à choisir, et dans la carte de sa pièce une fois
  la pièce donnée (Atelier). État, porte, pile, verrouiller, déverrouiller ; « Ouvrir la porte »
  seulement avec la gâche permise, après une confirmation.
- `fixtures/` : **construite** d'après la description publiée de l'API, pas capturée.
- **Vérifié sur du vrai matériel : pas encore.** Lecture et ordres essayés sur un faux service seulement.
- Reste : Opener, journal, codes du clavier, autorisations, piles du clavier et du capteur de porte.
