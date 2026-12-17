Reference (Python, numpy only) of the approved "cinema sound" version 3; the live Rust port is crates/mica-media/src/cinema_sound.rs and is tested against it (fixtures/cinema_sound_reference.txt comes from fixture.py).
scene.py needs src/l1-3.wav (macOS `say`, not in git) and the film4 score, so only fixture.py and ref_chain.py run from a clean checkout.
