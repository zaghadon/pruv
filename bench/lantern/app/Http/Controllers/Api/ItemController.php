<?php

namespace App\Http\Controllers\Api;

use App\Http\Controllers\Controller;
use App\Models\Item;

class ItemController extends Controller
{
    public function __invoke()
    {
        return ['data' => Item::query()->orderBy('title')->get(['id', 'title'])];
    }
}
