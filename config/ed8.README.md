# ed8 — German dictionary for eight discrete emotions

`ed8.yml` is copied unchanged from the replication data of

> Widmann, Tobias & Wich, Maximilian (2023). Creating and Comparing Dictionary, Word Embedding,
> and Transformer-Based Models to Measure Discrete Emotions in German Political Text.
> *Political Analysis* 31(4), 626–641. doi:10.1017/pan.2022.15

Replication data: Harvard Dataverse, doi:10.7910/DVN/C9SAIX (file `ed8.yml`, id 6193602),
licence **CC0 1.0**. ed8 builds on Rauh's (2018) augmented German sentiment dictionary.

Format: one YAML key per emotion (ANGER, FEAR, DISGUST, SADNESS, JOY, ENTHUSIASM, PRIDE, HOPE),
each a flow list of lowercase, fully inflected word forms (no wildcards, no phrases). A form can
belong to several emotions. Used by `src/emotion.rs`.
