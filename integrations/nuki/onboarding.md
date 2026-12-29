# Onboarding : Nuki

1. Dans l'application Nuki, la serrure est accessible à distance et reliée à un compte Nuki Web
   (<https://web.nuki.io>).
2. Dans Nuki Web, menu API, créer un jeton pour Moli avec deux droits seulement : voir les serrures
   (`smartlock.readonly`) et les manœuvrer (`smartlock.action`). Sans le second, Moli ne fait que lire.
   Ce jeton n'expire pas et ouvre la porte : une personne le donne elle-même à Moli, jamais dans un
   message, et le supprime de Nuki Web s'il a fui.
3. Demander si la porte peut être **ouverte** à distance (la gâche tirée), pas seulement
   déverrouillée. Par défaut, non.
4. **Le plus simple** : dans le tableau de bord, Système, carte « Serrure Nuki », une personne
   propriétaire colle le jeton, vérifie les serrures trouvées et ajoute. Son code est demandé ; rien à
   redémarrer. La même carte change le jeton ou la gâche, et retire la serrure. À faire depuis la
   maison : sur une page en `http://`, le jeton passe en clair entre le navigateur et Moli.

   **Ou à la main**, pour régler aussi le relevé : le jeton par un tube, jamais au clavier
   (`printf %s "$V" | moli-os secrets set <instance> token`), la déclaration, puis
   `moli-os check-config` et redémarrer. `moli.toml` l'emporte alors sur la carte.

   ```toml
   [[driver]]
   id = "nuki"
   kind = "nuki"
   # [driver.options]
   # poll_seconds = 30   # de 10 à 3600
   # latch = true        # proposer aussi les ordres qui ouvrent la porte
   ```
5. Vérifier d'abord la lecture : l'état est celui de l'application Nuki.
6. Puis un ordre, **quelqu'un devant la porte, ouverte, une clé en poche** : verrouiller, attendre que
   Moli le dise, déverrouiller. La gâche en dernier. Remettre la serrure comme avant.
