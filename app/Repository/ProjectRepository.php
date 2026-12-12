<?php

namespace App\Repository;

use App\Enums\ProjectStatusEnum;
use App\Models\DriverConfig;
use App\Models\Project;
use App\Models\User;
use App\Services\ProjectMemory;
use DB;
use Illuminate\Container\Attributes\CurrentUser;
use Illuminate\Support\Arr;
use Illuminate\Support\Collection;

readonly class ProjectRepository
{
    public function __construct(
        #[CurrentUser]
        protected User $user
    ) {}

    /**
     * A draft the user left in the creation wizard gives its name back to the project the user starts again.
     */
    public function storeInfo(mixed $data): Project
    {
        $this->user->projects()
            ->where('status', ProjectStatusEnum::DRAFT)
            ->where('name', $data['name'])
            ->when($data['id'] ?? false, fn ($query, string $id) => $query->whereKeyNot($id))
            ->get()
            ->each(fn (Project $draft) => $this->delete($draft));

        if ($data['id'] ?? false) {
            return $this->update(Project::findOrFail($data['id']), $data);
        }

        return $this->user->projects()->create($data);
    }

    public function storeDriverConfig(Project $project, array $data): DriverConfig
    {
        /**
         * @var DriverConfig $config
         */
        $config = null;

        if ($data['id'] ?? false) {
            $config = tap($project->driver_config)->update($data);
        } else {
            $config = $project->driver_config()->create($data);
        }

        return $config;
    }

    public function saveTableInfos(Project $project, array $data): Project
    {
        DB::transaction(function () use ($project, $data) {
            $project->driver_config->update([
                'disabled_tables' => $data['agentDisabled'] ?? [],
            ]);

            $project->update(['status' => ProjectStatusEnum::ACTIVE]);
        });

        return $project;
    }

    /**
     * Change the connection of the project, without touching the tables disabled for its agent.
     * The fields the new connection does not use, like the host of a SQLite database, are emptied.
     *
     * @param  array<string, mixed>  $connection
     */
    public function updateConnection(Project $project, array $connection): DriverConfig
    {
        $emptyConnection = ['host' => null, 'port' => null, 'username' => null, 'password' => null, 'ssh' => null];

        return tap($project->driver_config)->update([
            ...$emptyConnection,
            ...Arr::except($connection, ['id', 'from_id']),
        ])->load('driver');
    }

    /**
     * @param  list<string>  $agentDisabled
     */
    public function updateAgentTables(Project $project, array $agentDisabled): DriverConfig
    {
        return tap($project->driver_config)->update(['disabled_tables' => array_values($agentDisabled)]);
    }

    public function update(Project $project, array $data): Project
    {
        return tap($project)->update($data);
    }

    public function delete(Project $project): Project
    {
        return tap($project, function (Project $project) {
            $project->delete();

            new ProjectMemory($project)->delete();
        });
    }

    public function getRecentProjects(): Collection
    {
        return Project::clearDrafts()
            ->accessibleBy($this->user)
            ->with('driver_config.driver')
            ->latest()
            ->limit(4)
            ->get()
            ->each(function (Project $project): void {
                $project->driver_config?->withoutSecrets();
                // Only who manages a project may delete it from the list.
                $project->setAttribute('can_manage', $this->user->can('update', $project));
            });
    }

    /**
     * Every project the user may open, the last created first, with only what is needed to find and open one: the
     * connection gives its driver alone, without the connection string, which would build a driver for each project.
     *
     * @return Collection<int, Project>
     */
    public function getProjects(): Collection
    {
        return Project::query()
            ->accessibleBy($this->user)
            ->clearDrafts()
            ->with('driver_config:id,project_id,driver_id')
            ->latest()
            ->get(['id', 'name', 'description', 'path', 'created_at'])
            ->each(fn (Project $project): ?DriverConfig => $project->driver_config?->setAppends([]));
    }

    public function getProjectCount(): int
    {
        return Project::clearDrafts()->accessibleBy($this->user)->count();
    }

    public function switchDriverConfig(Project $project, mixed $cloningDriverConfig, mixed $agentDisabled): DriverConfig
    {
        $driverConfig = $project->driver_config;

        DB::transaction(function () use ($project, $cloningDriverConfig, $agentDisabled, $driverConfig) {

            $driverConfig->update([
                ...$cloningDriverConfig,
                'ssh' => $cloningDriverConfig['ssh'] ?? null,
                'disabled_tables' => $agentDisabled,
            ]);

            $project->update(['status' => ProjectStatusEnum::ACTIVE]);
        });

        return $driverConfig;
    }
}
