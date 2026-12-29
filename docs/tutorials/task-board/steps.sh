#!/usr/bin/env bash
# The commands of task-board.adoc, in page order. CI runs these regions.

# tag::path[]
export PATH="$HOME/.local/bin:$PATH"
# end::path[]

# tag::folder[]
mkdir -p ~/forge-shop
cd ~/forge-shop
# end::folder[]

# tag::checklist-create[]
frg --pretty checklist create release --items "write test,fix bug,update docs"
# end::checklist-create[]

# tag::checklist-next[]
frg checklist set release write-test completed > /dev/null
frg --pretty checklist ready release
# end::checklist-next[]

# tag::database[]
curl -fsSL https://www.ferrosa.ai/install.sh | bash -s -- --service --no-password
# end::database[]

# tag::database-ready[]
curl -fs --retry 60 --retry-delay 1 --retry-connrefused http://127.0.0.1:9090/readyz
# end::database-ready[]

# tag::keyspace[]
python3 -m venv ~/cqlsh-env
~/cqlsh-env/bin/pip install -q cqlsh
~/cqlsh-env/bin/cqlsh -u ferrosa_admin -p ferrosa_admin 127.0.0.1 9042 -e "CREATE KEYSPACE IF NOT EXISTS agent_memory WITH replication = {'class': 'SimpleStrategy', 'replication_factor': 1}"
# end::keyspace[]

# tag::password[]
mkdir -p ~/.config/forge-board
(umask 077; openssl rand -hex 16 > ~/.config/forge-board/password)
# end::password[]

# tag::role[]
printf "CREATE ROLE IF NOT EXISTS forge_board WITH PASSWORD = '%s' AND LOGIN = true;
GRANT ALL PERMISSIONS ON KEYSPACE agent_memory TO forge_board;" "$(tr -d '\n' < ~/.config/forge-board/password)" |
  ~/cqlsh-env/bin/cqlsh -u ferrosa_admin -p ferrosa_admin 127.0.0.1 9042
# end::role[]

# tag::config[]
cat > ~/.config/forge.toml <<EOF
cql_host = "127.0.0.1:9042"
cql_username = "forge_board"
cql_password_file = "$HOME/.config/forge-board/password"
EOF
# end::config[]

# tag::empty[]
frg task list
# end::empty[]

# tag::create[]
frg --pretty task create --title "Refuse a discount above 100 percent" --body "apply_discount accepts any number" --priority 60 | tee new-task.json
# end::create[]

# tag::id[]
task=$(python3 -c 'import json; print(json.load(open("new-task.json"))["task_id"])')
# end::id[]

# tag::start[]
frg task update "$task" --status in_progress > /dev/null
frg task comment "$task" --body "The check goes at the top of apply_discount" > /dev/null
frg --pretty task get "$task"
# end::start[]

# tag::link[]
child=$(frg task create --title "Test a discount of 150 percent" | python3 -c 'import json, sys; print(json.load(sys.stdin)["task_id"])')
frg task link "$task" "$child"
# end::link[]

# tag::complete[]
frg --pretty task update "$child" --status complete --result "Added a test for 150 percent"
# end::complete[]

# tag::board[]
frg task board | python3 -c '
import json, sys
for status, tasks in json.load(sys.stdin)["columns"].items():
    print(status, [task["title"] for task in tasks])'
# end::board[]
