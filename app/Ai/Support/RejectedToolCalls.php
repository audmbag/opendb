<?php

namespace App\Ai\Support;

use Laravel\Ai\Approvals\Decision;
use Laravel\Ai\Approvals\Decisions;
use Laravel\Ai\Contracts\AgentInput;

/**
 * The tool calls the user rejects, answered by the agent instead of ending its turn.
 *
 * The package ends the turn on a rejection given without a reason, and the user is left before a cancelled tool with
 * no word from the agent. Giving every rejection a reason makes the agent go on: it reads why the call did not run,
 * and tells the user so, in the web chat, the assistant of the diagram and the console alike.
 */
final class RejectedToolCalls
{
    /**
     * What the agent reads for a call rejected without a reason.
     */
    public const string REASON = 'The user rejected this tool call, so it did not run and nothing was changed. Do not try to reach the same result another way: tell the user the action was not done, and ask how they want to go on.';

    /**
     * The input with a reason for each rejection that has none. Any other input is left as it is.
     */
    public static function answered(AgentInput|Decisions|string $input): AgentInput|Decisions|string
    {
        $decisions = $input instanceof AgentInput ? $input->decisions() : $input;

        if (! $decisions instanceof Decisions) {
            return $input;
        }

        return $decisions->all()
            |> (fn (array $all): array => array_map(
                fn (Decision $decision): Decision => $decision->isRejected() && $decision->result === null ? Decision::reject(self::REASON) : $decision,
                $all,
            ))
            |> Decisions::from(...);
    }
}
