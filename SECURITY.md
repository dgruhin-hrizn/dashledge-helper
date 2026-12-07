# Security

Dashledge Host Helper runs as a service on people's machines and answers on their network, so its security matters more than its features.

## Reporting a vulnerability

Please don't open a public issue. Use GitHub's **Report a vulnerability** on this repository's Security tab. You'll get an answer within a week.

## What counts

Anything that lets someone:

- read readings without a valid token, or from an address that should be refused;
- learn a token, or a user's account name, home folder paths, command lines or window titles. The machine's host name and model are reported on purpose;
- write to the machine, run code, or make the helper fetch anything;
- slow the machine or exhaust its memory despite the limits.

## Rules the code keeps

- Every endpoint is a read. No request input reaches the OS beyond the `fields` filter.
- Tokens are stored as SHA-256 and compared in constant time. Logs and errors never contain a token, a path or a host name.
- Keys and token files are readable only by the helper's own user.
- Every request has a size, rate, concurrency and time limit.
- The helper never updates or downloads anything on its own.
