# Live network tests stay outside required CI

Required pull-request CI runs deterministic offline compatibility tests; live-network smoke tests run separately on a schedule or manual trigger and report against a reviewed per-platform status manifest (`working`, `auth-required`, `upstream-blocked`, `dead`). This avoids flaky external sites blocking every change while preserving a recurring signal for real extraction regressions.
