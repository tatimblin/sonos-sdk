---
title: Timers & Alarms
description: Sleep timers and alarm management.
---

## Sleep timer methods

| Method | Signature | Description |
|--------|-----------|-------------|
| `configure_sleep_timer` | `configure_sleep_timer(duration: &str)` | Set timer (format: `"HH:MM:SS"`) |
| `cancel_sleep_timer` | `cancel_sleep_timer()` | Cancel active timer |

## Set a sleep timer

```rust
use sonos_sdk::prelude::*;

fn main() -> Result<(), SdkError> {
    let sonos = SonosSystem::new()?;
    let speaker = sonos.speaker("Bedroom").unwrap();

    // Set a 1-hour timer
    speaker.configure_sleep_timer("01:00:00")?;

    // Set a 30-minute timer
    speaker.configure_sleep_timer("00:30:00")?;

    Ok(())
}
```

## Cancel a sleep timer

```rust
speaker.cancel_sleep_timer()?;
```

Equivalent to `speaker.configure_sleep_timer("")`.

## Check remaining time

```rust
let timer = speaker.sleep_timer.fetch()?;
match timer.remaining_ms {
    Some(ms) => println!("Time left: {}s", ms / 1000),
    None => println!("No sleep timer"),
}
```

The timer belongs to the group, so a group member reports its coordinator's
timer. `speaker.sleep_timer.watch()` follows every set, change and cancel; see
[Properties](/sonos-sdk/guides/properties/) for why `remaining_ms` is a snapshot.

## List alarms

Alarms belong to the household, not to one speaker, so they are on the system:

```rust
let alarms = system.alarms().expect("a speaker").fetch()?;
for alarm in alarms.iter() {
    println!(
        "#{} {} {} on {} ({})",
        alarm.id,
        alarm.start_time,   // household local time, "07:00:00"
        alarm.recurrence,   // ONCE, WEEKDAYS, WEEKENDS, DAILY or ON_135
        alarm.room,         // the speaker it plays on
        if alarm.enabled { "on" } else { "off" },
    );
}
```

`system.alarms()` returns `None` only for a system with no speakers. `watch()`
on it fetches the list and fetches it again each time an alarm is created,
changed or deleted, on any speaker or in the Sonos app: events say only that the
list changed.

## Create, change and delete alarms

```rust
use sonos_sdk::{Alarm, Recurrence};

let mut alarm = Alarm::new(0, kitchen.id.clone()); // the id is ignored on create
alarm.start_time = "07:00:00".into();
alarm.duration = "01:00:00".into();
alarm.recurrence = Recurrence::Weekdays;
alarm.enabled = true;
alarm.program_uri = "x-rincon-buzzer:0".into(); // the Sonos chime
alarm.volume = 20;
let id = system.create_alarm(&alarm)?;

system.set_alarm_enabled(id, false)?; // keeps every other setting
system.delete_alarm(id)?;
```

`update_alarm(&alarm)` replaces every setting of the alarm with `alarm.id`, so
start from one read from `system.alarms()`. Each write checks the alarm first
(`hh:mm:ss` times, volume 0-100, a recurrence Sonos accepts) and returns
`SdkError::ValidationFailed` without contacting a speaker. The writes do not
change `alarms().get()` themselves: Sonos moves the household's
`AlarmListVersion`, and a watched `alarms()` fetches the new list.

## Alarm methods

| Method | Signature | Description |
|--------|-----------|-------------|
| `snooze_alarm` | `snooze_alarm(duration: &str)` | Snooze active alarm |
| `get_running_alarm_properties` | `get_running_alarm_properties()` | Get details of ringing alarm |

## Know when an alarm is playing

`alarm_running` and `snooze_running` say whether an alarm is playing on the
speaker's group and whether it is snoozed. They come only from events: watch
them, and the subscription's first event fills them. There is no `fetch()`.

```rust
let ringing = speaker.alarm_running.watch()?;
let snoozed = speaker.snooze_running.watch()?;
for event in system.iter() {
    match event.change {
        PropertyChange::AlarmRunning(running) => println!("alarm playing: {}", running.is_running()),
        PropertyChange::SnoozeRunning(snooze) => println!("snoozed: {}", snooze.is_running()),
        _ => {}
    }
}
```

## Snooze an alarm

Only works when an alarm is currently ringing on the speaker:

```rust
// Snooze for 10 minutes
speaker.snooze_alarm("00:10:00")?;
```

## Get running alarm info

Fails with UPnP error 800 when no alarm is playing; `alarm_running` says
whether one is.

```rust
let alarm = speaker.get_running_alarm_properties()?;
println!("Alarm ID: {}", alarm.alarm_id);
println!("Group ID: {}", alarm.group_id);
println!("Started at: {}", alarm.logged_start_time);
```
