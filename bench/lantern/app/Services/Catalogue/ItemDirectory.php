<?php

namespace App\Services\Catalogue;

use App\Models\Item;

class ItemDirectory
{
    /** @param list<string> $titles */
    public function import(array $titles): void
    {
        foreach ($titles as $title) {
            $this->refresh($title);
        }
    }

    private function refresh(string $title): void
    {
        Item::query()->create(['title' => $title]);
    }
}
